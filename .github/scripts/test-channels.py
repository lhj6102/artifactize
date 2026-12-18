#!/usr/bin/env python3
"""Exercise release policy and Store API seams without credentials or network."""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import zipfile
import xml.etree.ElementTree as ET

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).with_name("channels.py")
spec = importlib.util.spec_from_file_location("channels", SCRIPT)
channels = importlib.util.module_from_spec(spec)
spec.loader.exec_module(channels)


@unittest.skipUnless(sys.platform == "linux", "Linux desktop smoke supervision")
class DesktopSmokeTest(unittest.TestCase):
    supervisor = [sys.executable, "-I", str(SCRIPT.with_name("smoke-linux.py")), sys.executable, "-I", "-c"]

    def test_cleanup_waits_for_a_detached_writer_that_ignores_term(self):
        app = """
import os, signal, sys, time
if os.fork() == 0:
    os.setsid()
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    print(os.getpid(), flush=True)
    for i in range(300):
        with open(sys.argv[1], "w") as f:
            f.write(str(i))
        time.sleep(0.05)
else:
    time.sleep(15)
"""
        with tempfile.TemporaryDirectory() as tmp:
            command = [*self.supervisor, app, str(Path(tmp) / "record")]
            with subprocess.Popen(command, text=True, stdout=subprocess.PIPE) as smoke:
                writer = int(smoke.stdout.readline())
                smoke.terminate()
                self.assertEqual(smoke.wait(timeout=12), 0)
                with self.assertRaises(ProcessLookupError):
                    os.kill(writer, 0)

    def test_an_early_app_exit_fails_the_smoke(self):
        result = subprocess.run([*self.supervisor, "pass"], capture_output=True, text=True, timeout=12)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("exited before smoke cleanup", result.stderr)


class ChannelsTest(unittest.TestCase):
    def test_store_manifest_lists_the_desktop_app_and_keeps_the_cli_alias(self):
        manifest = ET.parse(SCRIPT.parent.parent / "packaging/AppxManifest.xml")
        ns = {"f": "http://schemas.microsoft.com/appx/manifest/foundation/windows10",
              "uap": "http://schemas.microsoft.com/appx/manifest/uap/windows10",
              "uap5": "http://schemas.microsoft.com/appx/manifest/uap/windows10/5",
              "desktop4": "http://schemas.microsoft.com/appx/manifest/desktop/windows10/4"}
        applications = manifest.findall("f:Applications/f:Application", ns)
        self.assertEqual([(item.get("Id"), item.get("Executable")) for item in applications],
                         [("Artifactize", "artifactize.exe"), ("ArtifactizeDesktop", "artifactize-desktop.exe")])
        app, desktop = applications
        # Both stay listed in Start: a hidden Application would need a HeadlessAppBypass waiver.
        for application in applications:
            self.assertNotEqual(application.find("uap:VisualElements", ns).get("AppListEntry"), "none")
        self.assertEqual(desktop.findall("f:Extensions/uap5:Extension", ns), [])
        extensions = app.findall("f:Extensions/uap5:Extension", ns)
        self.assertEqual(len(extensions), 1)
        self.assertEqual(extensions[0].get("Category"), "windows.appExecutionAlias")
        self.assertEqual(extensions[0].get("Executable"), "artifactize.exe")
        alias = extensions[0].find("uap5:AppExecutionAlias", ns)
        self.assertEqual(alias.get("{" + ns["desktop4"] + "}Subsystem"), "console")
        self.assertEqual([item.get("Alias") for item in alias], ["artifactize.exe"])

    def test_store_uses_default_virtualization_and_keeps_windows_10_support(self):
        manifest = ET.parse(SCRIPT.parent.parent / "packaging/AppxManifest.xml")
        foundation = "{http://schemas.microsoft.com/appx/manifest/foundation/windows10}"
        restricted = "{http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities}"
        capabilities = manifest.find(foundation + "Capabilities")
        self.assertEqual([(item.tag, item.get("Name")) for item in capabilities],
                         [(restricted + "Capability", "runFullTrust")])
        self.assertFalse(any("Virtualization" in item.tag for item in manifest.iter()))
        family = manifest.find(foundation + "Dependencies/" + foundation + "TargetDeviceFamily")
        self.assertEqual(family.get("MinVersion"), "10.0.18362.0")
        self.assertEqual(manifest.getroot().get("IgnorableNamespaces"), "uap uap5 desktop4 rescap")

    def dry_run(self, channel, version, env, fixture=None):
        command = [sys.executable, "-I", str(SCRIPT), "publish", channel, "--version", version, "--dry-run"]
        with tempfile.TemporaryDirectory() as tmp:
            if fixture:
                path = Path(tmp) / "status.json"
                path.write_text(json.dumps(fixture))
                command += ["--store-status", str(path)]
            result = subprocess.run(command, env={**os.environ, **env}, text=True, capture_output=True, check=True)
        # Assert fixture annotations, but do not turn them into warnings on the test job.
        print("\n".join(line for line in result.stdout.splitlines() if not line.startswith("::")))
        return result.stdout

    def test_every_skip_is_annotated_and_summarized_without_changing_policy(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp) / "summary"
            with patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(summary)}):
                for channel, names in channels.SECRETS.items():
                    empty = {name: "" for name in names}
                    for version, reason in [("1.2.3-alpha", "skipped prerelease"), ("1.2.3", "missing")]:
                        output = self.dry_run(channel, version, empty)
                        self.assertIn(f"::warning title={channel} not published::", output)
                        self.assertIn(reason, output)
                enabled = {name: "fixture-not-a-credential" for name in channels.SECRETS["store"]}
                for application in [{}, {"pendingApplicationSubmission": {"id": "draft"}}]:
                    output = self.dry_run("store", "1.2.3", enabled,
                                          {"application": application, "status": {"status": "PendingCommit"}})
                    self.assertIn("::warning title=store not published::", output)
                lines = summary.read_text().splitlines()
                self.assertEqual(len(lines), 2 * len(channels.SECRETS) + 2)
                self.assertTrue(all("skipped" in line for line in lines))
                self.assertNotIn("fixture-not-a-credential", summary.read_text())

    def test_homebrew_current_skip_and_publish_have_distinct_run_page_results(self):
        args = SimpleNamespace(channel="homebrew", version="1.2.3", dry_run=False)
        with tempfile.TemporaryDirectory() as tmp:
            args.formula = str(Path(tmp) / "artifactize.rb")
            Path(args.formula).write_text("fixture formula")
            summary = Path(tmp) / "summary"
            for current in [True, False]:
                def command(argv, **kwargs):
                    return SimpleNamespace(returncode=0 if current or "diff" not in argv else 1)
                with patch.dict(os.environ, {"HOMEBREW_TAP_TOKEN": "fixture-secret",
                                             "GITHUB_STEP_SUMMARY": str(summary)}):
                    with patch("subprocess.run", side_effect=command):
                        with contextlib.redirect_stdout(io.StringIO()) as output:
                            channels.publish(args)
                text = output.getvalue()
                if current:
                    self.assertIn("homebrew: formula already current", text)
                    self.assertIn("::warning title=homebrew not published::", text)
                else:
                    self.assertIn("homebrew: published formula 1.2.3", text)
                    self.assertNotIn("::warning", text)
                self.assertNotIn("fixture-secret", text)
            self.assertEqual(len(summary.read_text().splitlines()), 2)
            self.assertIn("formula already current", summary.read_text())
            self.assertIn("published formula 1.2.3", summary.read_text())

    def test_api_status_text_cannot_inject_a_workflow_command_or_summary_line(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp) / "summary"
            with patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(summary)}):
                with contextlib.redirect_stdout(io.StringIO()) as output:
                    channels.store_pending({"pendingApplicationSubmission": {"id": "draft"}},
                                           {"status": "Pending%Commit\r\n::notice::fixture"})
            self.assertIn("Pending%25Commit%0D%0A::notice::fixture", output.getvalue())
            self.assertFalse(any(line.startswith("::notice") for line in output.getvalue().splitlines()))
            self.assertEqual(len(summary.read_text().splitlines()), 1)

    def test_prereleases_and_missing_secrets_skip(self):
        for channel, names in channels.SECRETS.items():
            with self.subTest(channel=channel):
                env = {name: "" for name in names}
                self.assertIn("skipped prerelease", self.dry_run(channel, "1.2.3-alpha.1", env))
                self.assertIn("missing", self.dry_run(channel, "1.2.3", env))
                env = {name: "fixture-not-a-credential" for name in names}
                self.assertIn("would publish", self.dry_run(channel, "1.2.3", env))

    def test_workflow_gate_emits_skip_and_enable_outputs(self):
        with tempfile.TemporaryDirectory() as tmp:
            output = Path(tmp) / "actions-output"
            env = {**os.environ, "GITHUB_OUTPUT": str(output), "HOMEBREW_TAP_TOKEN": ""}
            command = [sys.executable, "-I", str(SCRIPT), "gate", "homebrew", "--version", "1.2.3"]
            result = subprocess.run(command, env=env, text=True, capture_output=True, check=True)
            self.assertIn("missing HOMEBREW_TAP_TOKEN", result.stdout)
            self.assertEqual(output.read_text(), "enabled=false\n")
            env["HOMEBREW_TAP_TOKEN"] = "fixture-not-a-credential"
            subprocess.run(command, env=env, check=True)
            self.assertEqual(output.read_text(), "enabled=false\nenabled=true\n")

    def test_store_certification_and_manual_drafts_are_not_deleted(self):
        env = {name: "fixture-not-a-credential" for name in channels.SECRETS["store"]}
        for status in ("Certification", "CommitStarted", "PreProcessing", "PendingCommit", "CertificationFailed"):
            fixture = {"application": {"pendingApplicationSubmission": {"id": "previous"}}, "status": {"status": status}}
            output = self.dry_run("store", "1.2.3", env, fixture)
            self.assertIn("skipped pending submission", output)
            self.assertIn(status, output)
        fixture = {"application": {}, "status": {}}
        self.assertIn("first submission", self.dry_run("store", "1.2.3", env, fixture))

    def test_formula_references_both_archive_binaries(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for target in channels.MAC_TARGETS:
                (root / channels.archive_name("1.2.3", target)).write_bytes(b"fixture archive")
            subprocess.run([sys.executable, "-I", str(SCRIPT), "generate", "homebrew", "--version", "1.2.3",
                            "--dist", tmp, "--output", str(root / "homebrew")], check=True)
            formula = (root / "homebrew/artifactize.rb").read_text()
            self.assertIn('bin.install "artifactize", "artifactize-tools"', formula)
            self.assertIn("test do", formula)
            for target in channels.MAC_TARGETS:
                self.assertIn(channels.archive_name("1.2.3", target), formula)

    def test_cask_installs_the_universal_desktop_app(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dmg = root / channels.desktop_name("1.2.3", channels.MAC_DESKTOP_TARGET)
            dmg.write_bytes(b"fixture dmg")
            subprocess.run([sys.executable, "-I", str(SCRIPT), "generate", "cask", "--version", "1.2.3",
                            "--dist", tmp, "--output", str(root / "cask")], check=True)
            cask = (root / "cask/artifactize.rb").read_text()
            self.assertTrue(cask.startswith('cask "artifactize" do'))
            self.assertIn('app "Artifactize.app"', cask)
            self.assertIn('binary "#{appdir}/Artifactize.app/Contents/MacOS/artifactize"', cask)
            self.assertIn("artifactize-desktop-v#{version}-universal-apple-darwin.dmg", cask)
            self.assertIn(channels.sha256(dmg).lower(), cask)

    def test_store_preserves_listing_and_replaces_packages_before_commit(self):
        calls = []
        submission = {"id": "new", "fileUploadUrl": "https://upload.invalid/fixture",
                      "listings": {"en-us": {"description": "published listing"}},
                      "applicationPackages": [{"fileName": "old.msix", "fileStatus": "Uploaded"}]}

        def api(url, method="GET", body=None, token=None):
            calls.append((url, method, body))
            self.assertEqual(token, "fixture")
            if url.endswith(channels.STORE_ID):
                return {"lastPublishedApplicationSubmission": {"id": "old"}}
            if method == "POST" and url.endswith("/submissions"):
                return submission
            return {}

        def upload(url, archive):
            self.assertEqual(url, submission["fileUploadUrl"])
            with zipfile.ZipFile(archive) as package:
                self.assertEqual(package.namelist(), ["new.msix"])
                self.assertEqual(package.read("new.msix"), b"test msix")
            calls.append(("upload", "PUT", None))

        with tempfile.TemporaryDirectory() as tmp:
            package = Path(tmp) / "new.msix"
            package.write_bytes(b"test msix")
            env = {name: "fixture" for name in channels.SECRETS["store"]}
            summary = Path(tmp) / "summary"
            with patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(summary)}):
                with patch("urllib.request.urlopen", return_value=io.BytesIO(b'{"access_token":"fixture"}')):
                    channels.submit_store(package, env, api=api, upload=upload)
            self.assertIn("store: committed submission new", summary.read_text())
            self.assertNotIn("https://upload.invalid", summary.read_text())
        self.assertEqual([call[1] for call in calls], ["GET", "POST", "PUT", "PUT", "POST"])
        update = calls[2][2]
        self.assertEqual(update["listings"], {"en-us": {"description": "published listing"}})
        self.assertEqual(update["applicationPackages"], [
            {"fileName": "old.msix", "fileStatus": "PendingDelete"},
            {"fileName": "new.msix", "fileStatus": "PendingUpload",
             "minimumDirectXVersion": "None", "minimumSystemRam": "None"}])
        self.assertTrue(calls[-1][0].endswith("/commit"))

    def test_live_store_path_skips_before_mutating_pending_submission(self):
        calls = []

        def api(url, method="GET", body=None, token=None):
            calls.append(method)
            self.assertEqual(method, "GET")
            if url.endswith("/status"):
                return {"status": "Certification"}
            return {"pendingApplicationSubmission": {"id": "previous"}}

        env = {name: "fixture" for name in channels.SECRETS["store"]}
        with patch("urllib.request.urlopen", return_value=io.BytesIO(b'{"access_token":"fixture"}')):
            with contextlib.redirect_stdout(io.StringIO()) as output:
                channels.submit_store(Path("not-read.msix"), env, api=api)
        self.assertEqual(calls, ["GET", "GET"])
        self.assertIn("Certification", output.getvalue())


if __name__ == "__main__":
    unittest.main()
