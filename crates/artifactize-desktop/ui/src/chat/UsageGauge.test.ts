// The composer's context gauge against a mocked command boundary: a click opens its popover
// with the session's context and what the session, today and its project cost, as the library
// sums them; a cost no agent reported reads `—`; Esc and a click outside close it, and Usage
// in Settings opens Settings on its Usage tab.
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/svelte";
import { afterEach, expect, it } from "vitest";
import type { ChatContextUsage, ChatSessionUsage } from "../ipc/client";
import { renderHosted } from "../test-host";
import UsageGauge from "./UsageGauge.svelte";

const SESSION = "c-0123456789abcdef";
const USAGE: ChatContextUsage = { used: 168_000, size: 200_000, cost: { amount: 0.5, currency: "USD" } };

afterEach(() => {
  cleanup();
  clearMocks();
});

function backend(answers: ChatSessionUsage[]) {
  const asked: string[] = [];
  mockIPC((cmd, args) => {
    if (cmd !== "chat_session_usage") return null;
    asked.push((args as { id: string }).id);
    return answers[Math.min(asked.length, answers.length) - 1];
  });
  return asked;
}

const usd = (amount: number) => ({ cost: [{ amount, currency: "USD" }] });

const sums = () =>
  [...screen.getByRole("dialog", { name: "Usage" }).querySelectorAll("dt")].map((term) => [
    term.textContent,
    term.nextElementSibling?.textContent,
  ]);

it("opens on a click with the context and what the session, today and its project cost", async () => {
  const asked = backend([{ session: usd(0.5), today: usd(1.25), project: "shop", projectSpent: { cost: [] } }]);
  renderHosted(UsageGauge, { session: SESSION, usage: USAGE });
  const gauge = screen.getByRole("button", { name: "Usage: 168k of 200k tokens, $0.50" });
  // The share in use from 80% marks the ring, and the meter reads the tokens aloud.
  expect(gauge.classList.contains("high")).toBe(true);
  expect(within(gauge).getByRole("meter", { name: "Context used" }).getAttribute("aria-valuetext")).toBe("168k of 200k tokens, $0.50");
  expect(gauge.textContent).toContain("84%");
  expect(screen.queryByRole("dialog", { name: "Usage" })).toBeNull();
  // The sums are read before the popover opens, so it opens on them.
  await waitFor(() => expect(asked).toEqual([SESSION]));

  await fireEvent.click(gauge);
  expect(gauge.getAttribute("aria-expanded")).toBe("true");
  await waitFor(() =>
    expect(sums()).toEqual([
      ["Context", "168k of 200k tokens"],
      ["This session", "$0.50"],
      ["Today", "$1.25"],
      ["This project", "—"],
    ]),
  );

  await fireEvent.keyDown(window, { key: "Escape" });
  expect(screen.queryByRole("dialog", { name: "Usage" })).toBeNull();
  expect(document.activeElement).toBe(gauge);
  await fireEvent.click(gauge);
  await screen.findByRole("dialog", { name: "Usage" });
  await fireEvent.pointerDown(document.body);
  expect(screen.queryByRole("dialog", { name: "Usage" })).toBeNull();
});

it("reads the sums again with each report and opens Settings on Usage", async () => {
  const asked = backend([
    { session: usd(0.25), today: usd(0.25), project: "shop", projectSpent: usd(0.25) },
    { session: usd(0.5), today: usd(0.5), project: "shop", projectSpent: usd(0.5) },
  ]);
  const hosted = renderHosted(UsageGauge, { session: SESSION, usage: { ...USAGE, cost: { amount: 0.25, currency: "USD" } } });
  await waitFor(() => expect(asked).toHaveLength(1));
  // The same report again reads nothing; a new one reads the sums again.
  await hosted.rerender({ usage: { ...USAGE, cost: { amount: 0.25, currency: "USD" } } });
  await hosted.rerender({ usage: USAGE });
  await waitFor(() => expect(asked).toHaveLength(2));
  await fireEvent.click(screen.getByRole("button", { name: /^Usage: / }));
  await waitFor(() => expect(sums()[1]).toEqual(["This session", "$0.50"]));

  await fireEvent.click(screen.getByRole("button", { name: "Usage in Settings" }));
  expect(screen.queryByRole("dialog", { name: "Usage" })).toBeNull();
  expect(hosted.app.settingsTab).toBe("usage");
  expect(hosted.app.monitor.settings).toBe(true);
});
