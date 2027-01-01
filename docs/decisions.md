# Decisions

Where the Rust Studio deliberately differs from the TypeScript backend it replaced, and the choices the goldens and
tests rely on. A deliberate behaviour change edits its golden in the same commit and adds a line here.

## Telegram bot

- The bot interface is Russian only: no `en` interface locale, no 🌐 Language settings screen, only `ru` catalog
  strings; menu fingerprint and locale-dependent parts use `ru` constantly. English content stays: English posts, `en`
  targets and channels, `schedule_en`, the `en` queue filter. Code, comments and logs are English (repo rule).
- Consequences: `setMyCommands` uses the `ru` description (TypeScript sent EN; `entry/bootstrap.json` differs on
  purpose). An actor with no stored locale reads as `en` in TypeScript; Rust always renders `ru`, and the goldens are
  recorded with `ru` stored explicitly. `ru.json` was exported with the EN value wherever the `ru` key was missing,
  because `t()` fell back to `catalog.en`, which kept the rendered output.
- Removed the English reply-keyboard triggers (`☰ Menu`, `📝 Text`, `🎬 Video`); `parity/bot-goldens/entry/menu-button.json`
  and its seed meta lost step 2 (`☰ Menu`).
- Removed the interface-locale setting: MCP `studio_locale`/`studio_locale_update`, the `settings` report's per-admin
  `locale`, and the domain/repository reads and writes. `bot_ui_settings.locale` stays in the schema, unread; a first
  timezone row takes its default. Goldens: `parity/ops/catalog.json` lost both tools; `parity/ops/scenarios/mcp.json`
  and `crates/ops/tests/scenarios/mcp.json` lost the three locale steps of "studio reads and settings" (its journal
  and `bot_ui_settings` rows follow); `parity/ops/scenarios/reads.json` lost `administrators[].locale`;
  `parity/ops/http.json` calls `studio_youtube_signature` instead of `studio_locale` for the MCP auth checks;
  `crates/domain/tests/{scenarios,studio_scenarios}{,.golden}.json` lost the locale calls, and their `bot_ui_settings`
  rows now show the column default `en`.
- `crates/foundation/locales/ru.json` is the source of truth for the interface catalog, edited by hand since the one
  export from the old catalog. First edit: `settings.category-system-body` drops «язык» (there is no language setting) —
  «⚙️ Система\n\nЧасы, копия базы и цифры, которые вводятся руками.»; the golden harness asserts the recorded TypeScript
  text and expects the new one (`deliberate_deviations`).
- `conversationSessions.save` carries the expected-revision check in the upsert's own `WHERE`
  (`ON CONFLICT … DO UPDATE … WHERE revision = expected`; zero rows → `action.session-stale`) instead of reading the
  revision first. Non-racing results match TypeScript; a revision bumped between read and write is refused, not overwritten.
- `retryVideoTarget` carries the retryable status it read in the target update's own `WHERE` (`… AND status = ?`; zero
  rows → `err.retry-only-failed`, nothing armed). A target that moved between read and write is refused, not overwritten.
- Story cards: an emoji inside the headline renders in colour (Noto Color Emoji via resvg), not as the text-coloured
  silhouette librsvg drew. Layout and line breaks are unchanged; the pixel fixtures cover cards without an inline emoji.

## Delivery

- Zernio TikTok video requests enable comments, duets and stitches.
- `refreshXToken` writes the renewed pair only if the `platform_tokens` row is still the one it read
  (`UPDATE … WHERE updated_at = ? AND sealed_refresh_token IS ?`; with no row read, `INSERT … ON CONFLICT DO NOTHING`).
  Zero rows → `XRefresh::Superseded`: neither the row nor the live config is touched, and the loop logs it at info. The
  OAuth callback still writes unconditionally. A pair reconnected between read and write is kept, not overwritten by the
  older refresh.
- `crates/providers`: any Stories answer other than an explicit "not sent" settles as ambiguous; a YouTube upload or Reels
  publish that succeeded without returning an id is reported with no id instead of failing into a retry (a second post);
  result-object key order may differ from TypeScript where requests stay byte-identical.
- `crates/delivery` and `crates/providers`: a split Discord post refused on a later message returns a partial publication
  (`_discordMessageIds`) and the retry sends only the rest (TypeScript threw and re-posted the first message);
  reconciliation confirms a job and its target together, the target fenced on still being the unanswered publication,
  and releases the job when it moved; a video publish job whose target is held for verification completes without
  touching the target (TypeScript failed it into a retryable state, i.e. a second upload); a publish attempt is dropped
  at its timeout instead of running on unobserved.
- `story-media-prune` and `disk` list Story variants sorted by name, not in the filesystem's directory order (which
  differed between hosts and broke the ops golden on CI); the golden's plan is in sorted order.
- Studio submits the public site's canonical `/posts/<id>/<slug>/` and `/ru/posts/<id>/<slug>/` URLs to IndexNow.
  The slug is shortened at word boundaries as on the public site. The old paths redirect and remain feed identities.
- A `site-display-repair` plan can match an unset editorial date with `expected_updated_at: null`.
  Set `keep_story_cards: true` for a date-only repair. The plan still requires the recorded editorial fingerprint.

## Telegram Stories (`crates/mtproto`)

- Stories run in process on grammers 0.12 (`mtproto::MtprotoStories` behind `providers::adapters::StoriesClient`); there is no
  sidecar, no `STORIES_SIDECAR_*` variable. `ops telegram-stories-login` signs in itself.
- The session file stays in mtcute 0.32's SQLite layout (`auth_keys`, `key_value['dc_main']` as `serializeBasicDcOption`),
  read and written by `mtproto::session::SessionFile`, so production's signed-in account carries over. A new home DC or
  permanent key is written back (`dc_main` as version 2); grammers' peers and update state stay in memory; a test-server
  session is refused.
- A Story that fails before `stories.sendStory` is handed to the sender — connect, identity, channel resolution, the
  upload, or the 120 s deadline running out during them — is not sent; TypeScript counted any non-RPC error inside
  mtcute's `sendStory` (an upload deadline included) as possibly posted. After it, an RPC error with code 500 and up or
  negative is ambiguous (TypeScript: every RPC error was not sent). Nothing is retried except a flood wait of at most
  10 s; a dropped connection never is.
- `stories.sendStory` is byte-identical to mtcute's (`crates/mtproto/tests/send_story.golden.json`) except for the
  upload: the file is named by its base name (mtcute sent the absolute path it was given: `InputFile.name`,
  `documentAttributeFilename`), and the upload carries its MD5 (mtcute: empty) in 512 KiB parts.
- `foundation::time` looks zones up in the bundled tzdb explicitly: grammers enables jiff's default features, which
  would otherwise put the host's `/usr/share/zoneinfo` first and accept names `Intl` refused (`posixrules`).
- Removed dead config `GROK_CLI_PATH`, `STORY_CARD_RENDERER_ENTRY`, `ENABLE_X_METRICS`, `ENABLE_X_PROFILE_METRICS`,
  `VIDEO_FRAME_DIR`, `METRICS_REFRESH_INTERVAL_SECONDS`, `CREATOR_PROFILE_REFRESH_INTERVAL_SECONDS` (never read) and
  the `DEPLOYMENT_ENV` twin of `NODE_ENV`, which alone now gates production; the config.json golden lost those keys and
  its "creator refresh too small", "node production only" and "deployment production only" cases. An env file that
  still sets them is ignored, as every unknown variable is. `deploy/studio.compose.yaml` still sets `DEPLOYMENT_ENV` for one
  release: the deploy agent rolls back the image under the current compose file, and older images refuse to start
  without it.

## Plain Rust in place of JavaScript coercions

- Post and user text is trimmed by `foundation::text::TrimText`: Unicode whitespace and U+FEFF, not U+0085, as the
  TypeScript backend trimmed it, so a pasted byte-order mark never reaches a publication. Machine strings (headers,
  environment, ids, operator arguments) use `str::trim`, and regexes use Rust's `\s`; the one golden this reaches is
  `foundation/tests/fixtures/text.json` (`redact`: a U+0085 ends the redacted token).
- JSON numbers are read as numbers. An entity's offset and length, a media item's `asset_id`, a stored id and a
  result's `retryAfterMs` are also read from their decimal text; hex, `Infinity` and a blank-as-0 are not numbers, so
  `Retry-After: 0x10` asks for no delay (`runtime/tests/fixtures/runtime.json`).
- An adapter result's `ok`, `skipped`, `deferred`, `partial` and `retryable` keep the queue's truthiness
  (`errors::result_flag`): an answer that says published in any JSON form must not be retried. Other flags count only
  when `true`: a plan target enabled by `1` or `"yes"` is off.
- An entity whose length is negative is dropped where it used to move with its part (`content/tests/fixtures/thread.json`,
  `joined` and `chains`); a heading level that is no integer renders `<h2>`, was `<hNaN>` (`text.json`, `html`).
- A result's non-string `error` is recorded as its JSON (`{"status":502}`, was `[object Object]`), and null ids are left
  out of `externalIds` (`publishing.json`).
- DeepSeek's `temperature` is written as serde writes an f64: the fixture's `1` and `0` are `1.0` and `0.0`
  (`runtime.json`); production's `0.1` is unchanged.
- `site-display-repair` and `site-metadata` read their reviewed plan into serde structs (`ops/src/handlers/reviewed_plan.rs`):
  a refused plan names its first problem, `Invalid plan: <serde's message at line and column>` or `Invalid plan: <field>
  <rule>`, where zod listed every issue as JSON (`parity/ops/scenarios/media.json`, three refusals). A timestamp is
  checked by `is_iso_instant`, not zod's pattern.

## Test data

- The TypeScript comparisons are committed goldens recorded under ffmpeg 6.1.1 (the CI and production build). Delivery
  scenarios keep their `DATA_DIR` under `/tmp/solo-publisher-goldens/` on every machine, because media cache keys hash
  the file's path; the channels golden writes the runtime row's build revision as `<revision>`. The secret box
  round-trips in Rust and still opens the TypeScript-sealed fixtures.
- Delivery scenario media inputs are committed bytes (`crates/delivery/tests/fixtures/`), not made by ffmpeg at test
  time: the mpeg4 clip came out different per core count (slice threading), and the site golden hashes what is derived
  from it. What ffmpeg's encoders write (WebP variants, posters) is compared by path and links, with names taken from
  their hashes read as the file they name, because those bytes follow the ffmpeg build.
- Sampled time.json/text.json/plural.json down to their signal rows (950→80 KB, 709→104 KB, 7.4→1.6 KB): recorded rows
  are kept verbatim, dropped only; the plural test's row floor went from 200 to 40 with it.

## Media processor (`crates/media_processor`, binary `media-processor`)

- Routes, auth, status codes, bodies, JSON shapes and key order, the cache layout, the hourly 24 h prune, port 8787 and
  every `MEDIA_PROCESSOR_*` variable are unchanged from TypeScript; `site_vertical` is kept although no client sends it.
  The image is `debian:trixie-slim` with Debian's `ffmpeg` and `intel-media-va-driver`; no Bun.
- One vertical media recipe (`crates/vertical_media`) for both executors, `Encoder::{Software, Vaapi}` being the only
  thing the argv branches on (device args, `format=nv12,hwupload`, codec flags). The VAAPI argv is byte-identical to the
  TypeScript (`crates/vertical_media/tests/remote_recipe.golden.json`); the local software argv is unchanged. The probes
  stay apart: remotely duration is capped at 59 s and absent audio counts as 128 kbps, locally neither.
- Deliberate deviations: a `MEDIA_PROCESSOR_*` number that does not parse refuses the start (TypeScript ran with `NaN`);
  the work and cache directories are created at start; a request sharing a render that threw gets 503
  `media_processing_shared_job_failed` (TypeScript: 500); a filesystem or spawn failure is a 500 with a
  `media_processor_error: …` text body, and an unmeasurable work disk a 500 `media_processor_work_dir_unavailable: …`
  (TypeScript: Bun's error page); an ffprobe that cannot start reads as an unreadable source; `/health` `queued` is
  always 0 (distinct work was never queued); the bearer token is compared in constant time; SIGTERM stops the process
  (PID 1). The completion log line keeps the TypeScript shape (`job`, `timings` at the top level), not the Studio
  logger's `details`.
- The media image rebuilds on `crates/media_processor`, `crates/vertical_media`, the workspace `Cargo.toml`/`Cargo.lock`
  and `deploy/media-processor/{compose.yml,Dockerfile*}`; `vertical_media`, `Cargo.toml` and `Cargo.lock` rebuild the
  Studio image too, `crates/media_processor` does not.

## Tooling

- Developer and CI tooling is `cargo xtask` (`crates/xtask`, alias in `.cargo/config.toml`): `check [--jobs N]
  [STEP...]` (language, fmt, clippy, test, build — serial, stops at the first failure; CI's `rust` job runs it step by
  step, `.githooks/pre-push` runs `language fmt clippy`), `ops-prod`, `image-smoke <image>` (the image as an argument,
  not `IMAGE`), `deploy-release` (CI's deployment), `family-routes` (CI pipes `caddy adapt` into it). The language gate fails on any TypeScript,
  JavaScript or Python source outside the allow-list in `crates/xtask/src/check.rs`. Dropped with the TypeScript: knip,
  biome, taze, the Dockerfile workspace gate, `package.json`, `bun.lock`, `bunfig.toml`, the coverage ratchet, the
  `typescript` check step. `bun audit` is `cargo-audit audit` on `Cargo.lock`, when it changes and weekly.
- The production route is `cargo xtask ops-prod [--as alex|maru]`. It runs `/app/bin/ops` directly as `-u 1000` (it ran
  `bun /app/ops/cli.js` as `-u bun`, the same uid and groups), passes `OPS_INVOCATION=cargo xtask ops-prod --as <name>`,
  prints `ops-prod → <name> (<container>)`, and reads `OPS_SSH_TARGET` from the repository root's `.env.local` when the
  variable is not set. The guide's production prefix and `parity/ops/catalog.json` say `cargo xtask ops-prod`.
- Without `OPS_INVOCATION`, `guide`'s local prefix is `ops` (`/app/bin` is on the image's PATH).
  `parity/ops/catalog.json` and `parity/ops/scenarios/mcp.json` are edited for it.
- Removed the self-host install path (install.sh, root compose, docs/install*); deploy/ is the only way the Studio runs.

## Deploy agent and image

- The deploy agent is Rust (`crates/deploy_agent`, binary `deploy-agent`, hyper 1 on a current-thread runtime): routes,
  bearer check, status codes, `{ok, target, release, currentRevision}` and `{ok: false, message}` bodies, the state
  file, env file rewriting, every `docker`/`docker compose` argv but one, the 90 s/2 s/5 s health timings, the 150 s
  remote timeout, the lock, the retry schedule, the notification texts, the `deploy_rb_ask:`/`deploy_pr_ask:` callbacks
  and every `DEPLOY_*` variable are unchanged. Deliberate changes: the configuration check runs
  `docker compose … run --rm --no-deps --entrypoint /app/bin/studio-entrypoint <service> --check-config`; a request runs
  detached from its connection, so a caller hanging up no longer cancels a deployment between replacing a container and
  rolling it back; state and env files are written beside the target and renamed into place; every URL it calls must be
  `http://`, checked at start; a remote agent that refuses the connection is retried (the OS's `Connection refused`
  matches the transient pattern), a request that times out is not; a non-boolean `configCheck` refuses the start. Kept
  though inert: `docker image inspect <container name>` for the running image's digest and id, which Docker resolves
  only for images.
- The configuration check is a per-target setting, `"configCheck"` in `DEPLOY_TARGETS_JSON` (on unless `false`); the
  media processor's target, whose image has no `studio-entrypoint`, turns it off. A request that names no target goes to
  `alex`, or to the only target of an agent that drives one (the Studio host's agent calls the media processor host's
  agent as `POST /v1/deploy`); `DEPLOY_DEFAULT_TARGET` stays removed and the single-target variables are not read
  (`deploy/README.md` derives `DEPLOY_TARGETS_JSON` from them once).
- The agent binary ships in the Studio image (`/app/bin/deploy-agent`, built in the same Dockerfile stage for
  `x86_64-unknown-linux-musl`, so it runs on the host whatever its glibc). `cargo xtask deploy-release` copies it out
  of the image it is deploying (`docker create` + `docker cp`) into `/home/deploy/bin/deploy-agent` on every run and
  restarts the unit only when the bytes differ. Which agent the restart runs is the unit's `ExecStart`, switched once per
  host by hand. VM-106's agent is not updated by any deployment.
- `deploy-release` reads the agent's state file with `cat` and parses it in the xtask (not `bun -e` on the host), and
  `IMAGE` must be a `ghcr.io/alexgetmancom/solo-publisher` digest before anything runs.
- The Studio image is built for linux/amd64 only.
- The Studio image runs on `debian:trixie-slim@sha256:8aa5a7bf…` (the media processor's pin) with `ca-certificates`,
  `tini`, setpriv from util-linux and the static ffmpeg/ffprobe 6.1.1 from `mwader/static-ffmpeg:6.1.1@sha256:a44cd22b…`;
  no Bun. Both hosts run the Rust deploy agent, which runs `studio-entrypoint --check-config` itself.
- The runtime user is `studio` (was `bun`): uid 1000, gid 1000, `/home/studio`, `/bin/sh`, so the data volumes, owned by
  uid 1000, carry over untouched. `studio-entrypoint` drops to it; `cargo xtask ops-prod` keeps `-u 1000`; `docker exec`
  takes `-u studio`.
- The healthcheck is `studio-entrypoint --ready` in both compose files: `GET /readyz` on `127.0.0.1:$PORT` (8788), healthy
  on a 2xx, 4 s timeouts under compose's 5 s. `studio-entrypoint` refuses an unknown argument: ignoring one as root
  started a second Studio. Cost, for the one release whose rollback target predates this: that image's entrypoint
  ignores `--ready`, and the Studio it then starts exits on the taken port before any worker, so a rollback to it under
  the new compose file reports unhealthy while the rolled-back Studio itself runs. `deploy-release` installs
  `deploy/studio.compose.yaml` on every deployment; no host step.

## TikTok videos through Zernio

`video-library` includes each target's `provider_post_id` (a string or `null`) alongside its platform `external_id`. Family matches TikTok statistics to a Studio video by the Zernio post ID, even when the platform ID is missing.

Connected TikTok accounts can receive scheduled and immediate video publications. The video wizard uses one caption for Reels and TikTok when both are selected. Each platform’s caption can be edited in the draft. The operator confirms public delivery with comments, duets and stitches off. The video worker holds an uncertain create for verification and checks any known Zernio post ID before considering another delivery.

Telegram updates the existing completion message when a Zernio video reaches a new outcome. A published Reel shows its link. A confirmed platform rejection shows the error and the target's retry button. An unresolved Reel with a known Zernio post shows two actions on the card and in the notice. Ordinary retry looks up the original provider post and queues another attempt only after a failure. The separate copy action warns that both Reels can appear, requires an explicit confirmation, and links to the copy for tracking. `video-settle --provider-post-id` without `--apply` reads the stored provider post without changing the target.

When an operator explicitly accepts the risk of a duplicate, `resend --ref video:629 --target instagram_reels --apply` creates one Instagram-only copy from the retained source and the original account. Its caption differs by a full stop on the opening line. The original delivery stays available for reconciliation. The original publication's journal records the copy in the same transaction that queues it, so repeating the command returns the same copy.

## Shorter Telegram video publishing

A standalone video starts intake. A Studio with accounts in one language starts the download immediately with every eligible platform selected. The first metadata prompt accepts a script or skips to the title. Its platform picker can change the initial selection. The draft edit menu can update the script later. The final metadata screen separates one-tap publishing from picking a future time. The calendar suggests the next weekday and weekend slots from the median local times in the owner's recent video history, with preset slots when that history is sparse.

## Publication verification alerts

Reconciliation bundles newly reported verification states into a single Telegram warning that names the publication references and targets. The event journal records each reported target timestamp so later polls and restarts keep unchanged targets quiet. A video with a provider post ID still gets its confirmation grace period.

## Reels from published posts

The CLI-only `video-submit` adds a reviewed local MP4 to the delivery catalog. The preview binds the file hash, accounts, language and copy. A new Reel includes the feed. Upload, review and public TikTok consent are unavailable to MCP agents.

`reel-from-post` previews one language's stored video and caption. Applying it queues a Reel without feed sharing through the existing video worker. The operations catalog, delivery count and usage fixtures include the new command. Other video drafts retain their feed sharing default.

## Posts reviewed outside the bot

`post-submit` publishes one text post that was written and approved in another system, in the owner's case the news desk of Family. One JSON file carries, for Russian and English, the site's article and the text of the social channels. The preview names the targets and the issues and binds them to a digest; `--apply` stores the draft, its plan and the site editions in one transaction, so a refused package leaves no draft behind.

It writes the same rows as a confirmation on the bot's card. Stories are left out of the default targets, because their card has not been seen by anyone. Articles are unique on the site, so the same file sent again answers with the publication it already made and a caller that lost the answer may ask again. The operation is CLI-only and is not offered to MCP agents. The operations catalog, the delivery count and the usage fixtures include it.

## YouTube client and Shorts

The operations catalog now accepts a Google web client through credential-set on standard input. The encrypted client secret belongs to the Studio, while each language keeps its own channel grant. A retained Reel can be sent to youtube_shorts with an explicit title. The original caption becomes the description and existing deliveries stay settled.

## Default post targets

The operations catalog exposes the complete default post target list through studio-profile-set. Omitted lists stay unchanged. Empty lists, duplicates and unsupported post targets are rejected.

## Site editions

The immediate post confirmation in Telegram now shows one author message
per social language, then one per selected site edition. Shared media is
not sent twice. Threads still publishes, but its extra cut and the technical
target lists no longer appear in previews. This also applies to the author
previews in manual scheduling. A Story selection leads to the same final
decision, not directly to the queue. Bot goldens cover the new message order,
button revisions, downstream message IDs and the extra tap after Stories.

The existing expiring conversation stores the displayed title, complete
rewritten body and moved entities with a fingerprint of the draft and
effective destinations. A tap
consumes that revision and commits the exact copy, or excludes both site
editions, in the same transaction as the plan. There is no second approval,
regeneration on delivery, or archive backfill. Scheduled posts are edited
by their site jobs when due instead. Manual metadata takes precedence.
The stored post, social payloads, permalinks and public schema are unchanged;
only the website response composes this copy. The site already reads its
heading from the first paragraph. Migration 0037 adds the separate copy,
invalidation and modification date triggers. The original TypeScript and bot
databases still exercise the upgrade. Step seeds are migrated privately before
replay, just like initial seeds. Backup table lists include site_intros and
the scenario goldens gain one migration row. The operations catalog, guide
and usage fixtures include two CLI-only sign-in commands and
the site editing meter. Neither credentials nor a model tool are exposed on MCP.

Migration 0038 adds the body and its entities to the same row. An older
row without a body still renders the original after its opening. New titles
and bodies pass or fail together, per language. Hidden link destinations
stay local; linking a different phrase or guessing between repeated labels
is not allowed. The scenario goldens add the 0038 migration row, and the
operations catalog and MCP scenario name complete site editions.
