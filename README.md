# opendeck-mistral

**Mistral Vibe Usage** is a plugin for [OpenDeck](https://github.com/nekename/OpenDeck) that puts your Mistral Vibe Code budget on a Stream Deck key: how much of the monthly budget is used, and when it starts over. It runs on Linux as a small native binary built on the [OpenAction API Rust crate](https://github.com/OpenActionAPI/rust). It uses the API key Mistral Vibe already keeps on your computer, so there is nothing else to set up.

![keys: 31 % used, 82 % (amber), 96 % (red), past the budget on pay-as-you-go, at the budget, a free plan with no Vibe budget, the key refused](docs/keys.png)

⬇️ **Download ready-to-install zip:** [`MistralVibeUsage.zip`](https://github.com/MSpiechowicz/opendeck-mistral/releases/latest/download/MistralVibeUsage.zip) (always the latest version; release notes and older versions are on the [Releases page](https://github.com/MSpiechowicz/opendeck-mistral/releases/latest)). See [Installation](#installation) below.

## The key

**Vibe Budget** shows the monthly Vibe Code budget, the same number Vibe's footer shows. The ring fills as the budget is used, with the percentage inside and the time until it starts over below. It turns amber from 75 % and red from 90 %. At the budget the key shows **MAX** and how long until it opens again. With pay-as-you-go on, going past the budget is allowed, so the key stays orange and says **pay as you go**.

When the account has no Vibe Code budget (a free plan, or a Vibe license that was taken away), the key shows the plan's name and **no Vibe plan**.

Press the key to read the numbers again; otherwise they are read every 5 minutes and the countdown ticks on its own. In the key's settings you can choose to show what is **used** or what is **left**; the panel also shows your plan, whether pay-as-you-go is on, and when the numbers were last read.

## How it works

The plugin picks the API key the way Vibe does: `MISTRAL_API_KEY` if it is set, otherwise the key Vibe keeps in the system keyring (service `ai.mistral.vibe`, read with `secret-tool`). It asks Mistral's billing API for `https://api.mistral.ai/v1/billing/subscription` (the plan, and whether pay-as-you-go is on) and `https://api.mistral.ai/v1/billing/budget` (the Vibe Code budget). The key is read again before every request, never stored by the plugin, and sent only to `api.mistral.ai`.

These are the endpoints Vibe itself uses; they are not documented for other tools, so a change on Mistral's side could break the key until the plugin is updated. In an organization, `/billing/budget` needs the permission to see the organization's usage; without it the key shows **no Vibe plan**.

## Requirements

- Mistral Vibe, signed in once (`vibe`), or `MISTRAL_API_KEY` set for OpenDeck.
- `secret-tool` (package `libsecret`, `libsecret-tools` on Debian/Ubuntu) and an unlocked keyring, unless you use `MISTRAL_API_KEY`.
- Linux, x86_64 or aarch64, glibc ≥ 2.35, OpenDeck ≥ 6.0.

## Installation

### Option A: from the zip

1. **Download the zip:** [`MistralVibeUsage.zip`](https://github.com/MSpiechowicz/opendeck-mistral/releases/latest/download/MistralVibeUsage.zip).
2. **Install it in OpenDeck:** go to **Plugins → Install from file** and pick the downloaded zip. Don't unpack it first.
3. **Put it on a key:** find the **Mistral Vibe Usage** category in the action list and drag **Vibe Budget** onto your deck.

### Option B: from source (git clone)

Needs a Rust toolchain ([rustup](https://rustup.rs)).

```bash
git clone https://github.com/MSpiechowicz/opendeck-mistral.git
cd opendeck-mistral
./build-zip.sh   # builds the binary and copies it into the plugin folder
ln -s "$PWD/io.github.mspiechowicz.mistral.sdPlugin" ~/.config/opendeck/plugins/
pkill -x opendeck || true
setsid opendeck >/dev/null 2>&1 &
```

### Troubleshooting

- **"No API key":** no `MISTRAL_API_KEY` and nothing in Vibe's keyring entry (or the keyring is locked). Run `vibe` and sign in, or unlock the keyring.
- **"Key refused":** Mistral turned the key down (revoked or deleted). Sign in to Vibe again to store a new one.
- **"no Vibe plan":** the key works, but the account has no Vibe Code budget right now.
- **"Offline":** the numbers could not be read for 20 minutes. The key comes back by itself.
- **Check by hand:** `target/release/vibe-usage --usage` prints what the plugin reads (never the key).

## Releases (automatic)

Every push to `main` that changes the plugin folder, the Rust sources (`src/`, `Cargo.*`) or `build-zip.sh` builds a release. [`.github/workflows/release.yml`](.github/workflows/release.yml) runs the tests and builds the binary for x86_64 and aarch64 Linux. It picks the next version from the [Conventional Commits](https://www.conventionalcommits.org/) messages since the last tag and writes it into `manifest.json`. Then it builds the zip and publishes it as a GitHub Release.

```bash
cargo test --release            # unit tests + a protocol test (fake OpenDeck, fake billing server)
./build-zip.sh                  # builds the binary, then dist/MistralVibeUsage.zip
target/release/vibe-usage --usage   # what the plugin reads, as JSON
tools/make-icons.sh             # writes every icon SVG from the renderer and renders them to PNG
python3 tools/next-version.py   # prints the version the next release would get
```

## License

GPL-3.0, see [LICENSE](LICENSE).

This is a personal project, not made by or affiliated with Mistral AI. Mistral and Vibe are trademarks of Mistral AI; the blocky M on the plugin icon is drawn in their style only to say which service the key is about.
