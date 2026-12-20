<p align="center">
  <img src="assets/phencord.svg" width="112" height="112" alt="Phesktop logo" />
</p>

<h1 align="center">Phesktop</h1>

<p align="center">
  <strong>Vesktop + Phoenix: a native, Vencord-style mod for Discord's new Rust desktop client, on Linux.</strong>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/license-MIT-43b581?style=flat-square" alt="MIT License" />
  <img src="https://img.shields.io/badge/built%20with-Rust-dea584?style=flat-square&logo=rust" alt="Built with Rust" />
  <img src="https://img.shields.io/badge/platform-Linux%20x86__64-2b2d31?style=flat-square&logo=linux&logoColor=white" alt="Linux x86_64" />
</p>

---

## Contents

- [Why Phesktop](#why-phesktop)
- [Highlights](#highlights)
- [Disclaimer](#disclaimer)
- [Platform support](#platform-support)
- [Requirements](#requirements)
- [Build from source](#build-from-source)
- [Install and run](#install-and-run)
- [Configuration](#configuration)
- [Plugins](#plugins)
- [ClaudeSearch](#claudesearch)
- [How it works](#how-it-works)
- [When Discord updates](#when-discord-updates)
- [Troubleshooting](#troubleshooting)
- [Contributing](#contributing)
- [Credits](#credits)
- [License](#license)

## Why Phesktop

Vesktop and Vencord mod the Electron build of Discord. They patch webpack modules and inject CSS and JavaScript into a Chromium renderer, and that cannot work on **Discord Phoenix**, Discord's new native desktop client written in Rust. Phoenix has no Electron, no DOM and no webpack.

Phesktop is a native mod loader for Phoenix built around two goals:

- **Linux support.** Phesktop runs on Linux x86_64 with ELF signature scanning, ELF signature scanning, `LD_PRELOAD` injection, a UI-thread bridge, D-Bus notifications, a desktop entry and a Phoenix downloader that suits Linux.
- **A native rewrite of Vencord plugins**, so a Vesktop and Vencord user can move to Phoenix and keep most of what they use, with a lot less memory and CPU than an Electron client.

> **Naming.** The crates, binary and library use the internal name `phencord` (`phencord-*`, the `phencord` command, `libphencord.so`, `~/.local/share/phencord`). Wherever this README shows `phencord`, that is the real command and path name.

## Highlights

- Native Rust loader injected into the Phoenix process, with no Electron, no WebView and no JavaScript runtime in the hot path.
- Signature scanning finds the functions it needs in the Phoenix binary and caches the result per binary hash, so it survives Discord updates better than hard-coded offsets.
- A Phencord settings area inside Phoenix's own Settings screen (plugins, themes, updater) rendered with Phoenix's native widgets.
- 185 registered built-in plugin entries, 165 of them Vencord-equivalent user-facing plugins. See [Plugins](#plugins) for the exact status of each one.
- Disabled plugins attach no hooks and do no background work.
- `phencord import-vesktop` brings your enabled plugins, their settings, QuickCSS and online themes over from Vesktop.
- `phencord install-desktop` creates an application-menu entry (and optional autostart entry) for the modded client.
- `.theme.css` themes and QuickCSS are applied onto Phoenix's `ManaTheme` colour table with hot reload.
- Conservative defaults: no automatic updates, no Nitro spoofing, no access-gate bypass. See [Design stance](#design-stance).

### Design stance

Phesktop aims to be a legitimate-use mod and ships with these defaults:

- **No automatic updates.** `updates.auto_check` is `false`, so nothing contacts GitHub until you click "Check for Updates" or run `phencord update`. An update installs only when you click "Update & Restart", and its SHA-256 is verified first.
- **No Nitro spoofing.** FakeNitro exists in the tree but is **off by default**, and the Vesktop importer forces it back off even if you had it on in Vencord.
- **No access-gate bypass.** The `_core/accessGate` plugin is controlled by `access_gate_bypass`, which defaults to `false` and is also forced to `false` by the importer.
- **No third-party API keys.** Phesktop does not ship credentials for any outside service.
- **Phoenix comes from Discord.** The downloader fetches Discord's official Phoenix build and verifies its SHA-256 before extracting.

## Disclaimer

Modifying the Discord client is against Discord's Terms of Service. Enforcement tends to target abuse, self-botting and spam rather than cosmetic mods, but **you use Phesktop entirely at your own risk**, and the risk is on your account.

Phesktop is an independent open-source project. It is **not affiliated with, endorsed by or associated with Discord Inc., Vencord or Vesktop.** "Discord" is a trademark of Discord Inc. You need your own Discord account to use Phoenix.

## Platform support

| Platform | Status |
|---|---|
| Linux x86_64 | Supported. This is the only platform the Linux port and the plugin work were developed and tested on. |
| Linux aarch64 | Code paths exist but are untested. Several Linux-specific parts (sigscan layouts, UI-thread bridge, actions layout) are only mapped for x86_64, and plugins that need them report themselves unavailable. |
| macOS (arm64, Intel) | Code paths exist. **Not tested.** |
| Windows (x86_64, arm64) | Code paths exist. **Not tested.** |

The GUI installer crate (`phencord-installer`) and the macOS DMG flow are not part of the Linux workflow. Build from source as described below.

Phoenix itself is a pre-release channel of Discord and changes often. Phesktop is only as current as the signatures it can find in the Phoenix build you run (see [When Discord updates](#when-discord-updates)).

## Requirements

- Linux x86_64 and a desktop session. Wayland and X11 are whatever Phoenix itself supports.
- A Discord account. Phoenix requires one, and Phesktop does not provide or replace it.
- A recent stable Rust toolchain via [rustup](https://rustup.rs/). There is no pinned `rust-toolchain` file; development here used rustc 1.90.
- A C toolchain and **libclang**, because the `rquickjs` dependency generates its bindings with `bindgen`. Install the equivalents of:
  - Debian and Ubuntu: `build-essential clang libclang-dev git curl`
  - Arch and derivatives: `base-devel clang git curl`
  - Fedora: `gcc make clang clang-devel git curl`
- A D-Bus session bus (desktop notifications go over D-Bus).

The Phoenix download is fetched by the launcher itself, so no extra tools are needed for it.

The loader and launcher do not need GTK or WebKit. Those are only needed by the `phencord-installer` GUI crate, which Phesktop does not use (see [Contributing](#contributing)).

## Build from source

```sh
git clone https://github.com/GibsonHF/phesktop.git
cd phesktop
cargo build --release -p phencord-loader -p phencord-launcher
```

The build produces two files in `target/release/`:

| File | What it is |
|---|---|
| `phencord` | The launcher and command-line tool |
| `libphencord.so` | The loader library that gets injected into Phoenix |

Run the test suite (the GUI installer crate is excluded, see [Contributing](#contributing)):

```sh
cargo test --workspace --exclude phencord-installer --release
```

## Install and run

### 1. Get Discord Phoenix

If you do not have Phoenix on this machine yet, let the launcher download Discord's official stable build. It verifies the SHA-256 from Discord's manifest before extracting anything:

```sh
./target/release/phencord install-phoenix
```

This installs into `~/.local/opt/discord-phoenix` (override with `--dir <path>`). Later, check for and apply Phoenix updates with:

```sh
./target/release/phencord update-phoenix --check
./target/release/phencord update-phoenix
```

`update-phoenix` asks for confirmation unless you pass `--yes`.

Already have Phoenix somewhere else? Skip this step and pass `--app <path>` to the commands below. Without `--app`, the launcher looks in `~/.local/share/phencord/phoenix`, then `~/.local/opt/discord-phoenix/bin/discord-phoenix`, then `/opt/discord-development`.

Sign in with your own Discord account when Phoenix starts.

### 2. Check that your Phoenix build is supported

```sh
./target/release/phencord check
```

This scans the Phoenix binary and prints one line per signature group, marked `[OK]`, `[WARN]` or `[FAIL]`. Add `--json` for machine-readable output and `--app <path>` to point at a specific install.

### 3. Launch

```sh
./target/release/phencord run
```

`run` starts Phoenix with `libphencord.so` in `LD_PRELOAD` and points the loader at its data directory. Use `phencord safe` (or `run --safe`) to start with plugins and themes paused, which is useful when something breaks.

### 4. Add a launcher entry (optional)

```sh
./target/release/phencord install-desktop
```

This copies the launcher and loader to `~/.local/opt/phencord/`, writes a `.desktop` entry named "Discord Phoenix (modded)" to `~/.local/share/applications/`, and installs an icon taken from the Phoenix package when one is found. Options:

| Flag | Effect |
|---|---|
| `--app <path>` | Phoenix install to launch (default `~/.local/opt/discord-phoenix`) |
| `--icon <png>` | Use your own icon instead of the packaged one |
| `--autostart` | Also write an autostart entry under `~/.config/autostart/` |
| `--dry-run` | Print the entry and what would change, write nothing |

Remove it again with `phencord uninstall-desktop`, which deletes the entry, autostart entry, icon and `~/.local/opt/phencord`.

### Command reference

| Command | Purpose |
|---|---|
| `phencord run [--app <path>] [--safe] [--dylib <path>]` | Launch Phoenix with the loader |
| `phencord safe [--app <path>] [--dylib <path>]` | Launch in Safe Mode |
| `phencord check [--app <path>] [--json]` | Scan a Phoenix binary and report which signatures resolve |
| `phencord install-phoenix [--dir <path>]` | Download and install Discord's official stable Phoenix |
| `phencord update-phoenix [--dir <path>] [--check] [--yes]` | Check for or install a newer Phoenix |
| `phencord download-phoenix [--out <dir>]` | Download and extract Phoenix into a directory (default `~/.local/share/phencord/phoenix`) |
| `phencord import-vesktop [--from <dir>] [--dry-run]` | Import Vesktop settings, see [Configuration](#configuration) |
| `phencord install-desktop [...]` / `uninstall-desktop` | Create or remove the launcher entry |
| `phencord init` | Create the data directory, a default `config.json` and a sample theme |
| `phencord install [--app <path>] [--dylib <path>]` / `uninstall` | Alternative mode: wrap the Phoenix binary with an `LD_PRELOAD` launcher (original kept as `.phencord-orig`) instead of injecting at launch time. Not needed for the workflow above. |
| `phencord update [--channel <beta\|nightly>]` | Check GitHub for a newer Phesktop release. Install it from the Updater page in Discord |

`phencord --help` prints the same list.

## Configuration

Everything lives in one data directory, `~/.local/share/phencord/` (or `$XDG_DATA_HOME/phencord`, or whatever `PHENCORD_HOME` is set to):

| Path | Contents |
|---|---|
| `config.json` | Main configuration (written with mode `0600`) |
| `themes/` | `.theme.css` files. A sample theme, `phencord-glass.theme.css`, is created on first run |
| `quickcss.css` | QuickCSS, applied on top of themes |
| `plugins/` | Optional user scripts for the sandboxed QuickJS runtime |
| `cache/` | Signature cache, `sigs-<sha256>.json` |
| `logs/phencord.log` | Log file (rotates to `phencord.log.old` at 5 MiB) |

### Enabling and disabling plugins

The easiest way is in Phoenix itself: **User Settings, Phencord, Plugins**. Each plugin card shows a badge when it is not working on your system (for example "Not working yet", "Unsupported on Phoenix" or "Built into Discord"), and plugins in that state never attach hooks.

You can also edit `config.json` while Phoenix is closed. Plugins are keyed by id, and per-plugin settings go under `plugin_settings`:

```json
{
  "plugins": {
    "messageLogger": true,
    "silentTyping": true,
    "claudeSearch": false
  },
  "plugin_settings": {
    "claudeSearch": { "port": 39017 }
  }
}
```

Plugin ids are listed in the Plugins UI and generally match the Vencord plugin name with a lower-case first letter (`MessageLogger` becomes `messageLogger`). A plugin that is not mentioned uses its built-in default, and most plugins default to off. Changes to `config.json` and `themes/` are hot-reloaded.

Other options you may care about:

| Key | Default | Meaning |
|---|---|---|
| `custom_css_enabled` | `true` | Apply `quickcss.css` |
| `active_theme` | none | Theme file from `themes/` to apply |
| `online_themes` | `[]` | HTTPS links to `.theme.css` files |
| `updates.auto_check` | `false` | Background update checks |
| `fake_nitro.enabled` | `false` | FakeNitro master switch (off by design) |
| `access_gate_bypass` | `false` | Access-gate bypass (off by design) |
| `debug_ui_ids` | `false` | Developer aid: dump UI element ids |

### Importing your Vesktop and Vencord settings

```sh
./target/release/phencord import-vesktop --dry-run
./target/release/phencord import-vesktop
```

The importer reads `settings/settings.json` and `settings/quickCss.css` from your Vesktop directory (`$XDG_CONFIG_HOME/vesktop`, else `~/.config/vesktop`; override with `--from <dir>`) and:

- enables every plugin that was enabled in Vencord and has a Phesktop equivalent, and converts their settings;
- copies QuickCSS to `quickcss.css`, the QuickCSS on/off flag, and your online theme links;
- skips Vencord internal API plugins, Vesktop shell features (such as VesktopPatches and WebKeybinds), web-only plugins with no Phoenix equivalent, and plugins deliberately not ported, and prints each skipped plugin with the reason;
- backs up an existing `config.json` and `quickcss.css` to `*.bak-<timestamp>` before writing;
- forces `access_gate_bypass`, `fake_nitro.enabled` and `updates.auto_check` to `false` and turns off the `fakeNitro` plugin, so a Vencord setup that used FakeNitro does not carry that over. FakeNitro's options are copied across so you can turn it on yourself later.

Local theme files that were enabled in Vencord are not copied. Put them in the `themes/` directory by hand. Always start with `--dry-run`: it prints the whole plan and touches nothing.

## Plugins

Phesktop registers **185** built-in plugin entries. 19 of those are internal infrastructure (Vencord's `*API` plugins, `_core/*` plumbing and the access gate), which leaves **166** user-facing plugins: 165 Vencord-equivalent plugins plus [ClaudeSearch](#claudesearch), which is specific to this project.

How to read the status column:

- **Ported**: implemented natively and active on Linux x86_64.
- **Ported (experimental)**: implemented, but at least part of it has only been checked against the Phoenix binary and unit tests, not confirmed on every Phoenix build. Expect rough edges, especially around where UI elements are placed.
- **Partial**: works, with specific features of the Vencord original missing (listed).
- **Not ported**: no working implementation on Linux. The plugin may still appear in the list, but its card is badged and enabling it does nothing.

| Status | Count |
|---|---:|
| Ported | 84 (19 of them experimental) |
| Partial | 15 |
| Not ported | 66 |
| **Vencord-equivalent total** | **165** |

Plus ClaudeSearch (project-specific, experimental, off by default).

This table is derived from the loader's support lists, its Linux availability rules and the development notes for this port. Phoenix is not under our control and some behaviour depends on the build you run, so **an individual plugin can still misbehave** even when it is listed as Ported. Please report it (see [Troubleshooting](#troubleshooting)).

### Partial

| Plugin | What is missing or different |
|---|---|
| AnonymiseFileNames | No per-upload toggle button (anonymising on send and at upload-slot creation works) |
| BetterFolders | Close Others and the dedicated folder sidebar work: opening a folder shows its servers in a scrollable column beside the server rail (drawn over the left edge of the channel list), and clicking an icon opens that server's first text channel. Close All Folders, Close All Home Button, Close Server Folder and Force Open are not active yet. Keep Icons, Show Folder Icon and the sidebar animation are not ported. |
| BiggerStreamPreview | No context-menu entry. A "View Stream Preview" button is added to the voice-channel row of a user who is streaming. The preview opens at about 512 px. |
| CallTimer | No timer in the hover card. A call already running when Phoenix starts is not timed. |
| CopyStickerLinks | The context-menu entry does not appear on Linux yet (needs the user and expression context-menu hook, which is not enabled on Linux) |
| ExpressionManager | Context-menu pieces do not work on Linux yet (same reason). Sticker cloning and "Remove From Recents" are not implemented. |
| FakeProfileThemes | Viewing other users' 3y3 profile colours is implemented. The profile-editor "copy 3y3" builder is not. |
| MemberCount | Member-list heading works. The server-rail tooltip is not implemented. |
| PermissionsViewer | Guild and channel menu items work. The user context-menu item and profile placement are missing. The sort-order setting is unused. |
| PlatformIndicators | Member-list and profile indicators only. Message-header icons are missing. |
| ShowHiddenChannels | Lists voice channels with connected users that you cannot see, in a modal opened from the server context menu (channel id plus the people connected, since Discord sends no names). Hidden **text** channel rows in the sidebar are experimental and in progress, are off by default, and have no lock icon yet. Hidden categories and the lock screen are not handled. |
| ShowHiddenThings | Paused-invites indicator and member-list timeout icons are implemented. The message-header timeout icon is missing. The mod-view option is not possible (the data is only sent to moderators). |
| SortFriendRequests | Pending requests are sorted by date. The "show dates" option cannot be done (the list rows are not accessible to the UI layer). |
| TypingTweaks | Role colours work. No click-to-profile. |
| UserVoiceShow | Member-list and profile versions only. No message-header placement and no double-click to join. |

### Ported with caveats (experimental)

Dearrow, DontRoundMyTimestamps, ForceOwnerCrown, FriendsSince, FullSearchContext, ImageFilename, InvisibleChat, MessageLatency, NoPendingCount, PetPet, ReplyTimestamp, ServerInfo, ShowTimeoutDuration, SilentMessageToggle, Translate, TypingIndicator, UnlockedAvatarZoom, ValidReply, WhoReacted.

Several of these (ForceOwnerCrown, FriendsSince, ServerInfo and TypingIndicator among them) read data out of Phoenix's own memory, because Phoenix does not send everything over the startup payload that Vencord used to rely on. The memory layouts were verified statically. If a value is wrong you will see an odd name or colour rather than a crash. Plugins that add buttons or text inside message rows can land in slightly the wrong place, because Phoenix lays message headers out with fixed positions.

### Ported

AlwaysExpandRoles, AutoDNDWhilePlaying, BetterGifAltText, BetterRoleContext, BetterRoleDot, BetterSearch, BetterSessions, BetterSettings, BetterYouTubeEmbeds, BlurNSFW, CharacterCounter, ClearURLs, ClientTheme, CopyFileContents, CustomCommands, CustomIdle, CustomRPC, DisableCallIdle, Experiments, FakeNitro (off by default, see [Design stance](#design-stance)), FixImagesQuality, GameActivityToggle, GifPaste, HideMedia, IgnoreActivities, IrcColors, JumpToTop, KeepCurrentChannel, LoadingQuotes, MessageLinkEmbeds, MessageLogger, MoreQuickReactions, MusicRichPresence, NewGuildSettings, NoMaskedUrlPaste, NoMosaic, NoReplyMention, NoTrack, NoTypingAnimation, NoUnblockToJump, NotificationVolume, OnePingPerDM, PlainFolderIcon, QuickMention, ReadAllNotificationsButton, RelationshipNotifier, SecretRingToneEnabler, SendTimestamps, ServerListIndicators, ShowAllMessageButtons, ShowMeYourName, SilentTyping, SpotifyShareCommands, StartupTimings, StickerPaste, StreamerModeOnStream, SuperReactionTweaks, TextReplace, Unindent, UnsuppressEmbeds, ViewRaw, VoiceChatDoubleClick, VolumeBooster, XSOverlay, iLoveSpam, plus the experimental ones listed above.

MessageLogger also lets you right-click a deleted message to open a small window with Copy Text, View Edit History and Remove Message. That window is experimental: it opens centred rather than at the cursor.

### Not ported

**Deliberately left out**

| Plugin | Why |
|---|---|
| NoF1 | Intentionally not ported (needs an OS keyboard hook that does not exist on Linux) |
| NoMiddleClickPaste | Intentionally not ported (needs a middle-click paste hook that does not exist on Linux) |
| SpotifyControls | Not maintained. The code is still in the tree but untested, and the settings importer skips it. |
| VcNarrator (Narrator) | Not maintained. The code (via `spd-say`) is still in the tree but untested, and the settings importer skips it. |
| GifProviderSwitcher | Not ported. Vencord's version calls Tenor and Giphy with API keys it scraped from other companies' apps. Phesktop does not ship third-party keys. A port would need your own Tenor and Giphy keys as settings plus hooks into Phoenix's GIF picker, which do not exist yet. |

**Not available on Linux** (the plugin needs an OS hook that only exists on Windows and macOS): OpenInApp, ReplaceGoogleSearch, NoSystemBadge.

**Built into Phoenix** (nothing to add): CopyUserURLs, PinDMs, Summaries, VoiceDownload.

**Needs browser, Electron or React internals** (does not exist in Phoenix): ConsoleJanitor, ConsoleShortcuts, CrashHandler, F8Break, FixCodeblockGap, NoDevtoolsWarning, PermissionFreeWill, ReactErrorDecoder, SpotifyCrack, ThemeAttributes.

**Registered but no native implementation yet** (they appear in the Plugins list with a "Not working yet" badge and enabling them does nothing): AccountPanelServerProfile, AddAttachments, AlwaysAnimate, AlwaysTrust, BetterGifPicker, BetterUploadButton, ColorSighted, CopyEmojiMarkdown, Decor, DirectFileDownload, EditUsers, FavoriteEmojiFirst, FixSpotifyEmbeds, FriendInvites, GreetStickerPicker, ImageLink, ImageZoom, ImplicitRelationships, MentionAvatars, MessageClickActions, MutedServersActivityBadge, MutualGroupDMs, NoBlockedMessages, NoOnboardingDelay, NoProfileThemes, NoServerEmojis, oneko, OverrideForumDefaults, PauseInvitesForever, PictureInPicture, PreviewMessage, QuickReply, RevealAllSpoilers, ReverseImageSearch, ReviewDB, RoleColorEverywhere, ShikiCodeblocks, ShowConnections, UserMessagesPronouns, USRBG, ValidUser, VencordToolbox, ViewIcons, VoiceMessages.

Anything in the Vencord catalogue that is not named on this page has no Phesktop equivalent at all.

### Wallpaper backdrop

The wallpaper backdrop (custom image behind Discord with blur and dim) has a Metal backend on macOS and a Win32 backend on Windows. On Linux the image is decoded but not drawn yet: the backend is a placeholder pending native Linux testing.

## ClaudeSearch

ClaudeSearch is a plugin written for this project. It runs a small HTTP server on **localhost only** so a local script or AI agent can query Discord through the client you are already logged in to, without needing a bot or a token. Responses are JSON.

- **Off by default.** Enable the `claudeSearch` plugin to start the server. Disabling the plugin stops it.
- **Localhost only.** It binds `127.0.0.1` on port `39017` by default (the plugin's `port` setting, range 1024 to 65535, requires a restart). Requests must carry a `Host` of `127.0.0.1:<port>` or `localhost:<port>`, and any request with an `Origin` header is rejected, so a web page in your browser cannot talk to it. At most 16 connections are served at once.
- **It acts as you.** Calls are made with your own session through Phoenix's own request layer, so they are subject to Discord's rate limits and the same Terms of Service concerns as any client mod. Searches are throttled to one every two seconds.

```sh
curl -s 'http://127.0.0.1:39017/guilds'
```

| Endpoint | Method | Parameters | Returns |
|---|---|---|---|
| `/guilds` | GET | none | Your servers (`id`, `name`) |
| `/channels` | GET | `guild` | Channels of a server |
| `/members` | GET | `guild` | Members of a server, gathered by name queries (capped at 150 queries, `truncated: true` when the cap is hit) |
| `/dms` | GET | none | Your DM and group DM channels, most recent first |
| `/search` | GET | `guild` or a DM `channel`, plus optional `content`, `author`, `channel`, `has`, `min_id`, `max_id`, `offset`, `sort_by`, `sort_order` | Matching messages and `totalResults` |
| `/messages` | GET | `channel`, optional `before`, `after`, `limit` (default 50, max 100) | Recent messages of a channel |
| `/pins` | GET | `channel` | Pinned messages |
| `/threads` | GET | `channel`, optional `offset` | Threads of a channel |
| `/send` | POST | JSON body `{ "channel": "<id>", "content": "<text>", "replyTo": "<message id>" }` (`replyTo` optional) | Sends one message, **only after you approve a confirmation dialog inside Discord**. Limited to one message per 5 seconds and 2000 characters. |
| `/relay` | GET, POST, DELETE | POST body `{ "source": "<id>", "destination": "<id>", "after": "<message id>" }` | Status, start or stop of a relay that forwards new messages from a source channel to a **DM or group DM**, roughly once a minute. Starting one needs your approval in a dialog. It stops itself after three failed sends. |

Notes:

- IDs are Discord snowflakes as strings. `/send` and `/relay` POST bodies must be sent with `Content-Type: application/json` and are limited to 8 KiB.
- The read endpoints are read-only. `/send` and `/relay` can write to Discord, which is why each one is gated behind an approval prompt in the client. An approval that is not answered in time counts as "no".
- Do not expose the port to other machines (for example by forwarding it). There is no authentication beyond being on the local machine.
- Using automation against a user account is against Discord's Terms of Service. Keep the volume low and use it for your own messages and servers.

## How it works

```
 phencord (launcher)                          Discord Phoenix process
 ───────────────────                          ───────────────────────
 find Phoenix binary  ──►  spawn with  ──►    libphencord.so loaded first
 pick libphencord.so       LD_PRELOAD,         │
 set PHENCORD_HOME,        PHENCORD_HOME,      ├─ is this the host process? (helpers and crash
 PHENCORD_SAFE_MODE        PHENCORD_SAFE_MODE  │   reporters are left alone)
                                               ├─ hash the binary, load or build the signature cache
                                               ├─ install inline hooks (phencord-hook)
                                               ├─ build the Settings pages, start the plugin bus
                                               └─ apply themes and QuickCSS to ManaTheme
```

**Launcher (`phencord-launcher`, binary `phencord`).** Finds the Phoenix executable, locates `libphencord.so` beside itself, and spawns Phoenix with `LD_PRELOAD` set to the loader. It also manages the Phoenix download, the desktop entry and the Vesktop import.

**Loader (`phencord-loader`, `libphencord.so`).** A `cdylib` with an `.init_array` constructor, so it runs as soon as the dynamic linker loads it, before Phoenix's own code. It only continues in the main Phoenix process. Chromium and media helpers, and the crash reporter, are skipped, and the loader removes itself from `LD_PRELOAD` so child processes do not load it. It then reads `config.json`, resolves signatures and installs the plugin bus and Settings UI.

**Signature scanning (`phencord-sigscan`).** Phoenix is a stripped Rust binary with no stable symbols. The scanner parses ELF (and Mach-O and PE, for macOS and Windows), decodes x86_64 machine code with `iced-x86`, and finds each function it needs by byte patterns and structural shape, requiring a unique match. Results are cached in `~/.local/share/phencord/cache/sigs-<sha256 of the Phoenix binary>.json`. The cache is reused only while both the binary hash and the scanner's schema version match, so a new Phoenix build or a new Phesktop build triggers a rescan on next launch.

**Hooking (`phencord-hook`).** Atomic inline detours and mid-function hooks with trampoline relocation (x86_64 via `iced-x86`, plus arm64), W^X page handling and thread parking while code is patched. Hooks for a plugin are attached only when it is enabled and detached again when it is disabled.

**UI tap (`ui_tap` in the loader).** The UI tap intercepts element construction and layout so plugins can find elements by their ids, add or hide elements, attach mouse listeners and change text. On Linux, work is posted onto Phoenix's UI thread through a wake-up on its `epoll_wait` loop.

**Plugin bus.** Routes gateway events, message hooks, voice and UI events to the plugins that are enabled. Plugins that cannot work on the current platform or Phoenix build are not activated and show a badge.

**Other crates.** `phencord-themes` parses `.theme.css` and writes colours into `ManaTheme`. `phencord-runtime` is a sandboxed QuickJS runtime for optional user scripts. `phencord-updater` fetches Discord's official Phoenix manifest and (when enabled) release information. `phencord-common` holds paths, config and the rotating log. `phencord-backdrop` holds the wallpaper backdrop and the Linux notification toast. `phencord-installer` is a GUI installer.

## When Discord updates

Phoenix is updated by Discord and is a pre-release client, so its binary changes often. Because Phesktop locates functions by signature rather than fixed address, many updates just work after an automatic rescan.

When an update changes the code a signature relies on, the affected piece stops resolving and the plugins that depend on it report themselves as unavailable (the card shows which hook is missing). Nothing is patched blindly: a hook is only attached after its bytes are verified, and a plugin whose signature cannot be found does nothing.

To see what a new Phoenix build broke:

```sh
./target/release/phencord check
```

Look for `[FAIL]` and `[WARN]` lines.

If something broke, please open an issue that includes:

- the Phoenix version and the SHA-256 printed by `phencord check`;
- your Phesktop commit;
- the `[FAIL]` and `[WARN]` lines from `phencord check`;
- the relevant lines of `~/.local/share/phencord/logs/phencord.log` (look for `sigscan`).

Do not paste messages, tokens or user data from the log.

### Updating both

Update Phesktop first, then Phoenix. A newer Phoenix on an older Phesktop can lose plugins or crash.

1. In Discord, open User Settings, go to the Phencord Updater page, click "Check for Updates" and then "Update & Restart". Version 0.1.0 cannot update itself, so download `phencord-linux-x86_64.tar.gz` from the [latest release](https://github.com/GibsonHF/phesktop/releases/latest) or rebuild from source once.
2. Close Discord and run `phencord update-phoenix`.

Phesktop never updates Phoenix behind your back. Use `phencord update-phoenix --check` when you want to know whether Discord has published a newer build. Be aware that moving to a newer Phoenix than the one Phesktop was last tested on can lose features until the signatures catch up.

## Troubleshooting

**Where are the logs?** `~/.local/share/phencord/logs/phencord.log` (previous log in `phencord.log.old`). If you set `PHENCORD_HOME` or `XDG_DATA_HOME`, look there instead. The launcher prints the log path when it starts Phoenix.

**Phoenix will not start, or crashes after a Discord update.** Start in Safe Mode, which skips plugins and themes:

```sh
./target/release/phencord safe
```

If that works, a plugin or theme is the cause. Disable plugins one at a time, or move `themes/` and `quickcss.css` aside.

**A plugin does nothing.** Open its card in the Plugins UI. A badge or notice means this Linux build or Phoenix version lacks something it needs. Then run `phencord check` and look at the log for `sigscan` lines.

**Force a fresh signature scan.** Delete the cache and relaunch:

```sh
rm ~/.local/share/phencord/cache/sigs-*.json
```

This is safe. The cache is rebuilt on the next start.

**"could not locate libphencord.so beside phencord binary".** The launcher looks for the loader next to itself. Either run it from `target/release/`, or pass `--dylib <path>`.

**"DiscordDevelopment binary not found".** Run `phencord install-phoenix`, or pass `--app <path>` to the Phoenix install.

**ClaudeSearch cannot bind its port.** Another program is using it. Change the plugin's `port` setting and restart Phoenix. A toast shows the failure.

**Start over.** `phencord uninstall-desktop` removes the launcher entry. Your data directory is not removed automatically, so delete `~/.local/share/phencord` yourself if you want a completely clean state.

## Contributing

Contributions are welcome: bug reports with logs, signature fixes for new Phoenix builds, plugin ports and Linux fixes.

### Layout

| Path | Contents |
|---|---|
| `crates/phencord-loader` | The injected library: settings UI, plugin bus, UI tap, Linux native-input bridge |
| `crates/phencord-launcher` | The `phencord` command-line tool |
| `crates/phencord-sigscan` | Binary parsing, signature locators, patcher |
| `crates/phencord-hook` | Inline hook engine |
| `crates/phencord-common`, `-themes`, `-backdrop`, `-runtime`, `-updater` | Shared config and paths, theme engine, backdrop and toast, QuickJS runtime, updater |
| `plugins/` | The native plugin implementations, grouped by area |
| `scripts/` | Packaging and repository checks |

### Build and test

```sh
cargo build --release -p phencord-loader -p phencord-launcher
cargo test --workspace --exclude phencord-installer --release
cargo test -p phencord-sigscan --features all-targets
cargo clippy --workspace --exclude phencord-installer --all-targets -- -D warnings
./scripts/check-file-lines.sh
```

- Clippy must pass with **zero warnings** (`-D warnings`).
- `scripts/check-file-lines.sh` enforces a hard limit of **500 lines per source file** across `crates/`, `plugins/` and `scripts/`. Split big files into focused modules.
- The GUI installer crate (`phencord-installer`) is excluded above because it needs WebKitGTK development packages and rustc 1.92 or newer. It is not used by Phesktop.
- Code style is plain `rustfmt` style, and new code should follow the style of the module it lands in. Do not add `unsafe` outside the crates and modules that already use it; many modules are `#![forbid(unsafe_code)]`.
- Add unit tests with your change. Signature locators are tested against synthetic binary images, so they run without Discord installed.

### Pull request flow

1. Fork the repository and create a branch named `<type>/<short-kebab-description>`, for example `fix/sigscan-hidden-channels`. Allowed types: `feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`, `revert`, `hotfix`, `release`.
2. Optionally enable the repository hooks that validate commit messages and branch names:

   ```sh
   git config core.hooksPath .githooks
   ```

3. Write commits and the PR title in [Conventional Commits](https://www.conventionalcommits.org/) form: `<type>(<optional-scope>): <imperative lowercase description>`, for example `fix(sigscan): tolerate reordered prologue in friend rows`. Useful scopes include `sigscan`, `loader`, `hook`, `launcher`, `updater`, `themes`, `backdrop`, `runtime`, `common`, `plugins` and `docs`.
4. Run the build, test, clippy and line-limit commands above before pushing.
5. Open a pull request against `main`. Describe what changed and how you checked it. Say clearly what you tested live against which Phoenix build and what you could only verify statically.
6. Keep changes focused. Please do not mix unrelated refactors into a fix.

### Project values

Changes that add Nitro spoofing, bypass access gates or server-side checks, abuse Discord's API, or enable self-update by default will not be accepted. Features that require credentials belonging to somebody else will not be accepted either.

### Reporting security issues

Do not open a public issue for a vulnerability. Report it privately through the repository's GitHub Security Advisories page.

## Credits

- **[Phencord](https://github.com/aerosstube/phencord)** by [aerosstube](https://github.com/aerosstube) is the upstream project Phesktop is forked from. The loader, signature scanning, launcher and native settings UI all build on its codebase.
- **[Vencord](https://github.com/Vendicated/Vencord)** and its contributors wrote the original plugins and ideas that the native plugins reimplement. Plugin authors are credited in each plugin's metadata.
- **[Vesktop](https://github.com/Vencord/Vesktop)** is the client this project exists to replace for people who want to move to Phoenix, and the source of the settings format the importer reads.

Phesktop is independent of Discord Inc., Vencord and Vesktop.

## License

MIT. See [LICENSE](LICENSE).
