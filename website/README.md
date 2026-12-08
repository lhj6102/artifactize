# artifactize.dev

The site for artifactize: the landing page at `/`, the blog at `/blog/` and the docs at
`/docs/` (Korean at `/ko/`, `/ko/blog/` and `/docs/ko/`), all
deployed from this directory to Cloudflare Workers (static assets).

| Path | Contents |
|---|---|
| `landing/` | The site's pages, copied to `dist/` as is except the HTML pages, which `layout.py` writes in each of their languages with the shared header, footer and settings button from `landing/_partials/` (see [Page languages and shared parts](#page-languages-and-shared-parts)). `index.html` is the landing page: a short hero, who it is for, the scroll story (`landing/story/`, native ES modules with JSDoc types; see its `README.md`), the terminal recordings and the install block. The development board at `/board/` (`landing/board/`, native ES modules with JSDoc types) reads the repository's branches, pull requests, `main-green` tag and releases from GitHub's public API in the visitor's browser, so it stays live without a redeploy; the note it reads in pull request bodies is defined by the development skills in `.agents/skills/`. The blog (`landing/blog/`, see [Blog](#blog)). Also the shared brand fonts (`landing/fonts/`, with their OFL licenses), the promo media (`landing/media/`), `404.html`, `_headers`, `_redirects` (the Korean docs' former `/docs/kr/` addresses), the install scripts `install.sh` and `install.ps1` (served at `/install.sh` and `/install.ps1`, tested by `.github/workflows/binaries.yml`) and `.assetsignore`, which keeps `jsconfig.json`, `story/README.md` and the `*.artf` declarations out of the deployed site. The brand images and favicons are copied from `../assets/brand/` at build time, and the hero's role animation and example graph images from `../assets/others/`. |
| `docs/` | The user docs as two [mdBook](https://rust-lang.github.io/mdBook/) books sharing `theme/`: `en/` (built into `dist/docs/`) and its Korean translation `ko/` (built into `dist/docs/ko/`), each with `book.toml` and `src/` (`SUMMARY.md` and the chapters). |
| `build.sh` | Builds everything into `dist/` (gitignored) and checks every internal link. |
| `layout.py` | Copies the site's pages, brand assets and demo GIFs into a destination shared by the build and preview, and writes each page in each of its languages with the shared parts. |
| `preview.py` | Opens a private HTTP preview of the site without the docs in your browser, without mdBook or other Python dependencies. |
| `check-links.py` | The internal link check that `build.sh` runs over `dist/`. |
| `../assets/brand/` | The sole brand source, generated images and social cards, generator, minimum tool requirements and Artifact declarations. |
| `make-media.sh` | Re-creates the promo media in `landing/media/` from the promo master (not the social card). |
| `demo/` | The VHS tapes, demo projects and scripts behind the terminal GIFs and the promo GIF (see [Recordings](#recordings)). |
| `wrangler.toml` | The Worker that serves `dist/` on `artifactize.dev`. |

## Build and preview

To try this tree's pages, run the **preview** Human tool in the Detail of the landing
page, the blog or a blog post, or run this from the workspace root:

```sh
python3 website/preview.py                                         # the landing page
python3 website/preview.py website/landing/blog/composable-evaluations/   # or any page, or /ko/blog/
```

It lays out the pages and their shared assets in a private temporary directory, serves
`http://127.0.0.1` on an available port and opens that URL in your default browser.
Only Python's standard library is needed. `/docs/` is not included; unknown paths
return the landing page's `404.html` with status 404. Ctrl+C or SIGTERM stops it;
after 30 minutes without a request it exits by itself. Both paths remove its
temporary files. Run the tool again to restart it. Root-absolute asset links need
HTTP, so do not open `landing/index.html` with `file://`.

For the full site, including docs, the build needs mdBook 0.5.4 (the version
`build.sh` and the workflow pin) and `python3`:

```sh
cargo install mdbook --version 0.5.4 --locked --root ~/.local   # or a release binary
MDBOOK=~/.local/bin/mdbook website/build.sh                      # writes website/dist
python3 -m http.server -d website/dist 8080                      # http://localhost:8080
```

`build.sh` fails when an internal link or `#anchor` in `dist/` does not resolve.
`MDBOOK` defaults to `mdbook` on `PATH`.

## Docs

The docs are the single source for the user guide and the reference; the README
links into them at `https://artifactize.dev/docs/`. Write chapters in
`docs/en/src/` and list each one in `docs/en/src/SUMMARY.md`.

`docs/ko/src/` is the Korean translation and keeps the same files, order and
meaning, with every link reaching the same target (English `/docs/` links become
`/docs/ko/`) and code, commands and output unchanged. Each Korean heading carries
its English anchor, `## 설치 {#install}`, so links and the language switch land on
the same section in both books. Change both books together.

`docs/theme/` restyles mdBook in the brand palette:

- `index.hbs` is mdBook 0.5.4's default template with a few marked
  (`artifactize:`) changes: the wordmark linking to `/`, links to the landing
  page and GitHub, the language switch to the same page in the other book, the
  Dark and Light themes only, previous/next cards and the shared fonts. Its labels
  follow the book's `language`. After an mdBook upgrade, re-apply these marks to the new default
  template (`mdbook init --theme` writes it).
- `css/variables.css` defines the dark (`navy`, the default) and light themes;
  `artifactize.css` styles the chrome and content; `highlight.css` and
  `tomorrow-night.css` color code from the same variables.
- The fonts come from `/fonts/fonts.css`, shared with the landing page;
  `theme/fonts/fonts.css` only keeps mdBook from bundling its default fonts.

## Page languages and shared parts

A page whose `<html>` carries `data-ko-lang="ko"` holds its English and Korean versions in one
file; `layout.py` writes the English one at its own path and the Korean one under `ko/`
(`landing/index.html` is `/` and `/ko/`, `landing/blog/index.html` is `/blog/` and `/ko/blog/`).
An element with `data-locale="en"` appears only on the English page and one with
`data-locale="ko"` only on the Korean page; elements without it appear on both. On the Korean
page, `data-ko-ATTR="value"` gives the element's `ATTR` that value, for example `data-ko-href`
or `data-ko-alt`. Put the Korean element right after its English one and change both together;
each page's Artifact has a `translates-ko` eval that compares them. The words `site.js` writes
come from its table for the page's `<html lang>`. The project sentence "Artifactize: Evaluation-driven development for people and AI agents." and the scroll story's graphic
stay English; the board, the privacy page and `404.html` are English only.

Every page includes the same header, footer and settings button from `landing/_partials/`,
each named on a line of its own: `<!--#include header.html -->`. The header has the logo (mark and name) on the
left, Blog, Docs and GitHub in the middle and a Download button on the right that downloads the
visitor's OS build, with every platform behind its arrow (without JS, or on a phone, it leads to
the install section). Below 768 px the header keeps the mark and a menu button, which opens the
links full screen. The settings button at the bottom right switches language and the dark or
light theme. In a partial, `{{page-en}}` and `{{page-ko}}` become the page's English and Korean
addresses; an English-only page offers the Korean home page. `_partials/` is not served.

## Blog

`landing/blog/index.html` lists the posts and `landing/blog/blog.css` styles the list and the
posts. Each post is a folder, `landing/blog/SLUG/`, with `index.html` (English and Korean in one
file, as above) and the images it shows, referenced by absolute paths
(`/blog/SLUG/figures/NAME.en.webp`, with `data-ko-src` for a Korean variant). Each post is its
own Artifact: add `artf blog-SLUG = blog-post!(slug = "SLUG")` to
`.artifactize/docs/docs-blog.artf` and list it in `docs-blog`'s `parts`. The macro gives it
reviews of both languages and of what it says about the product, an owner's sign-off, and a
**preview** Human tool that opens it laid out as on the site.

Blog pages also link `/fonts/pretendard/korean.css` after `/fonts/fonts.css`: Pretendard's
remaining official subsets, mostly Hangul, which the shared `fonts.css` leaves out.

## Brand assets

All brand files live in the top-level `assets/brand/`, outside `website/`.
`assets/brand/artifactize-icon.svg` is the owner's original and the single source
of truth. Edit only that artwork, never its generated outputs. The generator
derives the cropped header mark, README PNG, standalone square favicons and opaque
Apple icon in that same folder, the transparent Windows package logos in `msix/` (copied
into the Store MSIX by `.github/scripts/build-msix.ps1`), plus the 1200×630 social cards: `og.jpg` and
`og.ko.jpg` show the example graph from `assets/others/graph-example.en.png` and
`.ko.png` at the card's height, their edge columns repeated out to its width. The
1280×640 `github-social-preview.jpg` is the same English card at the 2:1 size GitHub
crops to; it is uploaded by hand as the repository's social preview (Settings →
General → Social preview) whenever it changes. Rendering uses 8× supersampling and LANCZOS with no timestamps or image
metadata. `build.sh`
copies the assets to their existing served URLs and injects the favicons into a temporary copy
of each book; no generated copies are committed under `landing/` or `docs/theme/`.

```sh
python3 assets/brand/build-icons.py
python3 assets/brand/build-icons.py --check
artifactize verify media-brand --recursive
```

Install the tools in the user's `python3` environment first: CairoSVG >=2.8,
Pillow >=12.1 and system Cairo (`python3-cairosvg`, `python3-pil` and `libcairo2`
on Ubuntu; or `python3 -m pip install -r assets/brand/requirements.txt`). No
project environment or automatic installation is used. Runtime preflight reports
missing tools clearly; artifactize's private HOME may hide `pip --user` modules.
The committed images use CairoSVG 2.8.2 and Pillow 12.1.1; after a renderer upgrade,
regenerate and commit the outputs if the byte check reports drift.

The `media-brand-icon/approved` Human eval owns artwork approval; `media-brand/generated`
waits for it and checks every output in memory without modifying files. The folder
uses its default artifactsum for its own files; its eval keys also include the source
artwork part's fingerprint, so artwork and generated outputs both affect reuse.
This is the brand drift check; there is no separate brand CI. The Website workflow
still builds and deploys committed assets. The logos in `demo/`, including
`demo/brand/logo/logo.svg`, are recording fixtures and intentionally unchanged.

## Landing page media

The promo video is the owner's motion graphic (1920×1080, 60 fps). The landing page
and the README no longer show it; `demo/media/promo.gif` is rendered from the video (see
Recordings).
The master is not committed; `make-media.sh MASTER.mp4` writes the web versions:
AV1 WebM and H.264 MP4 at 1600×900 and 30 fps, plus the poster (the "Reuse" frame).
The social cards (`og.jpg`, `og.ko.jpg`) are generated by `assets/brand/build-icons.py` from the example graph.
`media/promo-v10.en.vtt` holds the video's on-screen text as captions; keep it in
step with the video.

The landing page's hero shows the desktop app's demos and screenshots in tabs. It opens on
`graph-growth.gif`, this project's own Artifact Graph release by release, which the README
also shows; `review-loop.gif` follows. `assets/capture/demos.mts` records both from the real
app into `../assets/demos/`, and `layout.py` copies them into `media/`.

## Recordings

The terminal GIFs are real sessions
recorded with [VHS](https://github.com/charmbracelet/vhs) from the tapes in
`demo/`:

| Tape | Shows | Project |
|---|---|---|
| `reuse.tape` | `status`, then `verify` executes everything and the next `verify` reuses it all | `demo/shop` |
| `change.tape` | one changed file: `status` predicts one execution and names the file, `verify` re-reviews only that | `demo/shop` |
| `human.tape` | `verify` submits and returns; its artifactize-owned Run waits for the sign-off, and `verify --wait` follows it in the foreground; in `monitor`, Enter drills from the Run to the waiting eval and opens its Detail pane beside the tree, `c` claims the request, Tab reaches the tools, an output tool runs, `g` opens the GREEN schema form and Ctrl-S submits | `demo/brand` |
| `team.tape` | Alice's `verify` publishes to an `artifactize server`; Bob's `status` and `verify` reuse it | `demo/shop` |

```sh
cargo build --release
website/demo/record.sh               # or: website/demo/record.sh human
```

`record.sh` needs `vhs` (with `ttyd`), `ffmpeg`, `tmux` and `unshare`, and records
`target/release/artifactize` (set `ARTIFACTIZE_BIN` for another build). It writes
`demo/media/NAME.gif`. Each tape starts `demo/session.sh`, which runs the shell in private
user, mount, UTS, network and PID namespaces: user alice on host `laptop` with a
throwaway home, state and `/tmp`, a loopback-only network for the review store, and
no provider calls or GUI programs in the fixture. VHS itself needs a Chromium
browser. `DEMO_WORK` must be empty; `record.sh` creates it under `TMPDIR` and cleans
it on exit, and closing the fixture also stops its private tmux and server children.
The tapes use JetBrains Mono, so make it visible
to fontconfig (for example through `FONTCONFIG_FILE`) or change `FontFamily` in
`demo/settings.tape`.

The promo GIF, `demo/media/promo.gif`, is rendered from the landing
page's promo video by `website/demo/promo-gif.sh`: 640 px, 25 fps and 64 colours,
with a progress bar along the bottom edge. It needs `ffmpeg`.

## Deploy

`.github/workflows/website.yml` installs the pinned mdBook (checking the release
checksum), runs `build.sh` on pull requests that touch `website/`, `assets/` or
`.github/workflows/website.yml`, and
on stable `v*` release tags (excluding prerelease `v*-*` tags) deploys `website/dist` with
`wrangler deploy --config website/wrangler.toml`. The Worker serves the
`artifactize.dev` custom domain; unknown paths get `dist/docs/ko/404.html` under
`/docs/ko/`, `dist/docs/404.html` elsewhere under `/docs/` and `dist/404.html`
elsewhere. `workflow_dispatch` deploys the selected branch by
hand from the Actions tab. The Rust CI workflow skips pull requests that touch only
`website/`.

The deploy step is skipped with a notice when its secrets are missing.

### Owner actions

These are done for the current deployment; repeat them for a new account or zone.

- [ ] Create a Cloudflare user API token from the "Edit Cloudflare Workers"
      template, limited to this account and the `artifactize.dev` zone.
- [ ] Add the repository secrets `CLOUDFLARE_API_TOKEN` (that token) and
      `CLOUDFLARE_ACCOUNT_ID` (the Cloudflare account ID).
- [ ] Let the first deploy attach `artifactize.dev` as the Worker's
      custom domain. To serve `www.artifactize.dev` as well, add
      `{ pattern = "www.artifactize.dev", custom_domain = true }` to `routes` in
      `wrangler.toml`.
