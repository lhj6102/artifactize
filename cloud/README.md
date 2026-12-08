# Artifactize team store

The Worker serves the review store at `https://api.artifactize.dev`. D1 holds users,
teams and the record index. The private R2 bucket holds record bodies. The daily
03:00 UTC cron deletes reviews that have not been read or written for 90 days.

## One-time production setup

Use the Cloudflare account that owns the `artifactize.dev` zone. Use Workers Paid
so loading up to 1,000 records in a lookup has enough room for the R2 reads and
D1 queries. The R2 bucket does not need a public URL or a custom domain.

1. In GitHub **Settings → Developer settings → OAuth Apps**, create an OAuth App.
   Use `https://artifactize.dev` as its homepage and `https://api.artifactize.dev`
   as its authorization callback URL; the device flow does not redirect to it.
   Enable **Device Flow** in the app's settings. In `wrangler.toml`, replace the
   `GITHUB_CLIENT_ID` placeholder with the app's public client ID. Device flow
   does not use a client secret.
2. From this directory, install the pinned tools, sign in to Wrangler, and create
   the database and bucket:

   ```sh
   pnpm install --frozen-lockfile
   pnpm exec wrangler login
   pnpm exec wrangler d1 create artifactize-teams
   pnpm exec wrangler r2 bucket create artifactize-team-records
   ```

   In `wrangler.toml`, replace the placeholder D1 `database_id` with the returned
   ID. Keep the names and bindings as shown unless the resources use different names.
3. Apply the database migrations.

   ```sh
   pnpm exec wrangler d1 migrations apply DB --remote
   ```

4. Deploy the configured Worker, custom domain and cron:

   ```sh
   pnpm exec wrangler deploy
   ```

   `GET https://api.artifactize.dev/v1/whoami` without credentials should return
   `401` with `WWW-Authenticate: Bearer`. Keep request logging disabled: invite
   codes are credentials and appear in URL paths.

## Local verification

```sh
pnpm install --frozen-lockfile
pnpm run verify
```

The tests run the Worker and migrations using Miniflare with local D1 and R2 and
fake GitHub. They do not contact GitHub or Cloudflare. With Rust installed, run
`pnpm run test:cli` to build the repository's CLI and exercise sign-in, review
publication and reuse against the real Worker on loopback. The test uses
isolated CLI state and does not open a browser.

To run a client against a local Worker, apply the migrations with `pnpm exec wrangler d1 migrations apply DB
--local`, then run `pnpm exec wrangler dev`. Set `GITHUB_BASE_URL` to the local fake
GitHub origin and use a synthetic `GITHUB_CLIENT_ID` in an ignored `.dev.vars`
file. The fake serves `POST /login/device/code`,
`POST /login/oauth/access_token`, and `GET /user` at that origin. Leave
`GITHUB_BASE_URL` unset in production.
