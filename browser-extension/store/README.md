# The extension in the stores

How the Luch extension gets to the Chrome Web Store and addons.mozilla.org (AMO), and what only the maintainer can
do for it.

- `listing.md`: the store texts (English, Russian and Ukrainian), the permission justifications and the data disclosure answers.
- `PRIVACY.md`: the privacy policy (its GitHub address is the policy's link in both stores).
- `amo-metadata.json`: what AMO gets with the first listed upload (summary, description, category, license, notes
  for the reviewer). Generated from `listing.md`; edit both.
- `screenshots/`: 1280×800 screenshots in English and Russian (`-ru`) and the 440×280 promo tile (the tool also makes
  the Ukrainian `-uk` ones), made by
  `tools/shots.js` from the real popup and page controls with `tools/fake-host.py`'s made-up receivers.

## What CI does

On every push `.github/workflows/ci.yml` (job `browser-extension`) tests the extension, builds the packages
(`../package.js`) and lints the Firefox one with `web-ext lint`. On a `v*` tag it also:

1. **Fails unless both manifests have the tag's version** (`v0.6.0` needs `"version": "0.6.0"` in `manifest.json`
   and `manifest.firefox.json`). Bump both with the release.
2. Signs the Firefox package on AMO when the repository has `AMO_JWT_ISSUER` and `AMO_JWT_SECRET`
   (`web-ext sign`). Channel `listed` by default (the repository variable `AMO_CHANNEL`): the add-on's page on AMO,
   reviewed there, which Firefox then updates by itself; the first upload creates the page from
   `amo-metadata.json`. `unlisted`: signed at once, the `.xpi` attached to the release, no AMO page and no updates.
3. Uploads the store package to the Chrome Web Store and submits it for review when the repository has
   `CWS_CLIENT_ID`, `CWS_CLIENT_SECRET`, `CWS_REFRESH_TOKEN`, `CWS_PUBLISHER_ID` and `CWS_EXTENSION_ID`
   (`chrome-webstore-upload-cli`); the repository variable `CWS_PUBLISH=off` uploads without submitting. Before
   that it checks that luchctl allows the store's copy (below) and warns when luch-mac or luch-win do not yet.
4. Attaches to the release `luch-browser-extension-chrome-vX.zip` (unzip, *Load unpacked*),
   `luch-browser-extension-chrome-store-vX.zip` (the store's upload) and the Firefox one: the signed `.xpi`, or
   `luch-browser-extension-firefox-unsigned-vX.zip` with a note that release Firefox takes it only as a temporary
   add-on. A store that refuses does not hold the release back: its step is marked failed and the rest goes on.

## Extension ids

The Luch apps' native host lets in only the extensions it names, so every copy's id must be in all three hosts:
`luchctl/src/native.rs` `CHROME_IDS` here, `Sources/luchctl/NativeHost.swift` `chromeIDs` in luch-mac and
`src/browser.rs` `CHROME_IDS` in luch-win. Each app writes the host manifests by itself at every start (luchd, Luch.app,
the Windows tray), so an update that adds an id needs nothing done by hand.

| Copy | Chromium id | Firefox id |
|---|---|---|
| Loaded unpacked: the repository's folder, the release's `-chrome-` zip | `enoggfebgncdlpimolmheljkneecempd`, from the `key` in `manifest.json` | — |
| Chrome Web Store (also what Edge, Brave, Opera, Vivaldi and Yandex install from it) | `ekjbcgaelnobmdedabnbedpflgphhdfk`, chosen by the store on the first upload (December 2026) | — |
| Firefox: temporary, AMO listed or unlisted | — | `luch@toxblh.github.io` in every case (`browser_specific_settings`) |
| Microsoft Edge Add-ons (not used: Edge installs from the Chrome Web Store) | chosen by that store | — |

The Chrome Web Store refuses a first upload whose manifest has a `key` (it makes its own, and the private key of
`enoggfeb…` is not kept anywhere), so the store package leaves the `key` out. Once the store item exists:

1. Add its id to the three lists above, in all three repositories, and release the apps (CI uploads nothing to the
   store until luchctl has it).
2. Optionally, make the store's public key the `key` in `manifest.json` (dashboard → *Package* → *View public key*,
   the text between the `BEGIN`/`END` lines on one line): an unpacked copy then gets the store's id too, and
   `package.js --store-id` keeps that key in the store package, which the store accepts because it is its own. Keep
   `enoggfeb…` in the hosts' lists for copies people already loaded.

Until the apps know the store's id, a copy from the store says "Update the Luch app" (the browser's "access
forbidden"), with the download link.

## Checklist: what only the maintainer can do

Nobody else can create the accounts, accept the stores' terms or submit.

### Firefox (addons.mozilla.org), free

1. Sign in at <https://addons.mozilla.org/developers/> with a Mozilla account (create one; turn on two-factor
   authentication, which AMO requires for submitting) and accept the Firefox Add-on Distribution Agreement.
2. *Tools* → *Manage API Keys* (<https://addons.mozilla.org/developers/addon/api/key/>) → *Generate new
   credentials*: a **JWT issuer** (`user:12345:67`) and a **JWT secret**.
3. In <https://github.com/Luch-stream/luch-linux> → *Settings* → *Secrets and variables* → *Actions*:
   - secret `AMO_JWT_ISSUER` = the JWT issuer;
   - secret `AMO_JWT_SECRET` = the JWT secret;
   - optionally the variable `AMO_CHANNEL` = `unlisted` (self-hosted signed `.xpi`); leave it unset for the listed
     AMO page.
4. Push the next `v*` tag. The first listed upload creates the add-on from `amo-metadata.json`; then on its page in
   the Developer Hub add the screenshots (`screenshots/*.png`, the `-ru` ones for Russian and `-uk` for Ukrainian), the privacy policy
   (paste `PRIVACY.md`) and check the description. Reviews take from hours to a few days; AMO mails the result.

   Or by hand instead: <https://addons.mozilla.org/developers/addon/submit/> → *On this site* → upload the release's
   `luch-browser-extension-firefox-unsigned-vX.zip`, *Firefox* only (not Android: it has no native messaging), then
   the texts from `listing.md`.

### Chrome Web Store, 5 USD once

1. <https://chrome.google.com/webstore/devconsole> with the Google account that will own it: accept the developer
   agreement, pay the one-time 5 USD registration fee, set the publisher's contact e-mail (verify it) and, if asked,
   the trader/non-trader declaration (an individual giving it away for free: non-trader).
2. *New item* → upload the release's `luch-browser-extension-chrome-store-vX.zip` (or `browser-extension/dist/…`
   from `node browser-extension/package.js`). Do not publish yet. Note the **item id** (32 letters a–p) and the
   **publisher id** (*Account* page).
3. Fill in the listing from `listing.md`: *Store listing* (description, category, language, screenshots, promo tile,
   icon `icon-128.png`), *Privacy practices* (single purpose, each permission's justification, the data usage
   answers, the privacy policy's link). Then *Submit for review*. The `<all_urls>` host permission means an in-depth
   review: days rather than hours.
4. Give the item id to the three hosts (Extension ids, above) and release the apps.
5. For CI uploads, API access: in <https://console.cloud.google.com/> make a project, enable the **Chrome Web Store
   API**, set up the OAuth consent screen (External, add yourself as a test user, or publish it so the token does not
   expire after a week), create an **OAuth client ID** of type *Desktop app*, and get a **refresh token** for the
   scope `https://www.googleapis.com/auth/chromewebstore` (step by step:
   <https://github.com/fregante/chrome-webstore-upload-keys>).
6. In <https://github.com/Luch-stream/luch-linux> → *Settings* → *Secrets and variables* → *Actions*, the secrets
   `CWS_CLIENT_ID`, `CWS_CLIENT_SECRET`, `CWS_REFRESH_TOKEN`, `CWS_PUBLISHER_ID` and `CWS_EXTENSION_ID` (the item id);
   optionally the variable `CWS_PUBLISH` = `off` to only upload and press *Submit* yourself.

Only luch-linux needs these secrets: it builds and publishes the extension. luch-mac and luch-win need only the store
id in their lists.

### After both are live

Put the two store links in the apps' READMEs and in the popup's "Install" texts if wanted; the extension's own
`homepage_url` already points at this folder.
