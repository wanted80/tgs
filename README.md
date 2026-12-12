# tgs

`tgs` sends text and documents from your computer to a Telegram chat. Get an alert when an overnight backup fails, read a release summary on your phone, or find out which download just finished.

I made `tgs` for my own use to replace a tool I wrote by hand in Go years ago. I’m not sure why I chose Rust. Maybe I just wanted to see what would happen if I built something with AI in a language that was new to me. Enjoy!

## Install with Cargo

With Rust 1.100 or newer, install the published CLI and run `tgs setup` from your terminal. The installed command is `tgs`. The desktop app has its own download.

```sh
cargo install --locked tgs-cli
```

For the changes in this checkout, use `cargo install --locked --path .` instead.

## Send your first message

1. Download and extract the CLI archive (its name starts with `tgs-v`) for your computer. Choose `apple-darwin` for macOS, `linux-gnu` for Linux, or the Windows `.zip`. Choose `aarch64` for Apple Silicon or ARM64 Linux, and `x86_64` for Intel or AMD. Each archive has a matching SHA-256 checksum. [Download tgs](https://github.com/wanted80/tgs/releases/latest)
2. Open a terminal in the extracted folder. Run `./tgs setup` on Linux or macOS, or `.\tgs.exe setup` in Windows PowerShell. The wizard helps you connect an existing bot or create one. Paste the token at the hidden prompt when asked. [Open BotFather in Telegram](https://t.me/BotFather)
3. For a private chat, open the pairing link on your phone and tap **Start**. Back in the terminal, confirm the destination and accept the test message. You can also choose a group or a channel in the wizard. For a channel, give the bot permission to post.

To use `tgs` from any folder, put it in a directory on your `PATH`. From the extracted folder, use `./tgs` or `.\tgs.exe` instead.

```sh
tgs "Hello from my laptop"
```

Look for the message in Telegram. Add `--verbose` for a receipt in the terminal. If `tgs` opens a menu, choose **2** to see the destination and type a message.

![Terminal recording of choosing Send a message, typing “The backup is ready.” and seeing the delivery receipt.](docs/guided-send.gif)

*This recording uses a sample chat and a local stand-in for Telegram.*

## Try the desktop app

Choose the archive named `tgs-desktop-v…` for your computer. Extract it and open `tgs-desktop` or `tgs-desktop.exe` on Windows. On Linux, use a graphical session with OpenGL and either Wayland or X11. [Release downloads](https://github.com/wanted80/tgs/releases)

You can also start the desktop app from a checkout with the project’s Rust toolchain.

```sh
cargo run --locked -p tgs-desktop
```

Choose **Bot setup**, paste the token from BotFather, and choose a private chat, group, or known destination. For pairing, open the link in Telegram, press **Start**, then choose **Check for chat** in the app. Review the destination and choose **Save profile**. Choose **Send test message** to send one notification through the confirmed bot to the displayed chat, or **Continue to messages** to skip the test.

On **Send**, check the displayed chat, write a message, and choose **Send message**. After delivery, starting another draft checks the destination again. Both interfaces share the same profiles. Environment overrides apply to ordinary sends in both interfaces. Plain `cargo build --locked` builds the CLI on its own.

Drag one file into the composer or enter its path. The message becomes the caption. Review the chat and file before choosing **Send document**. A failed send keeps the draft.

| Connect a bot | Send a document |
| --- | --- |
| ![Setup with a blank token field and the private chat option selected](docs/desktop-setup.png) | ![A backup report ready to send to a local demo chat](docs/desktop-send.png) |

To edit a saved profile, select it under **Bot setup**. Leave the token blank to keep it. Verify the bot and confirm the chat before saving. **Remove local profile** asks for confirmation and leaves the Telegram bot active. If you change or remove the recipient of an existing draft, choose a profile and refresh the destination before sending.

## Put it to work

### Get a Telegram alert when a nightly backup fails

In `crontab -e`, adapt your existing backup entry. This one runs at 02:30 daily and alerts you only if the script returns a nonzero exit code. Use your backup script’s path and the full path from `command -v tgs`. Run setup as the user who owns the job. [Crontab syntax](https://github.com/cronie-crond/cronie/blob/master/man/crontab.5)

```cron
30 2 * * * "$HOME/bin/backup" || { rc=$?; /usr/local/bin/tgs --source backup "Nightly backup failed (exit $rc)."; exit "$rc"; }
```

### Read a Codex release summary on your phone

From a Git repository where you use Codex CLI, run this in a Linux or macOS shell. Progress stays in your terminal. When Codex finishes successfully, its final answer goes to Telegram. [Codex CLI scripting guide](https://developers.openai.com/codex/noninteractive/)

```sh
summary=$(codex exec "Summarize the last five commits for our release chat in three short, plain-text bullets.") &&
    printf '%s\n' "$summary" | tgs --source codex
```

### Get the name of a finished rTorrent download

Run `tgs setup` as the user that runs rTorrent. Add this line to that user’s `~/.rtorrent.rc`, substitute the full path to `tgs`, and restart rTorrent. Each completed download sends its name in the background. [rTorrent completion hooks](https://github.com/rakshasa/rtorrent/wiki/Common-Tasks-in-rTorrent#send-email-for-completed-downloads)

```text
method.set_key = event.download.finished,tgs_notify,"execute.nothrow.bg=/usr/local/bin/tgs,--source,rtorrent,--,Downloaded:,$d.name="
```

On a machine named `homeserver`, you’d see this in Telegram.

```text
[rtorrent · homeserver]
Downloaded: debian-netinst.iso
```

### Step away during a long .NET test run on Windows

Save this as `test-and-notify.ps1` in your .NET project and run `.\test-and-notify.ps1` from PowerShell. You get the result on your phone. The full output stays in the terminal, and the script returns the test runner’s exit code. [.NET test command](https://learn.microsoft.com/en-us/dotnet/core/tools/dotnet-test)

```powershell
dotnet test
$testExit = $LASTEXITCODE
if ($testExit -eq 0) {
    tgs --source dotnet "All tests passed."
} else {
    tgs --source dotnet "Test run failed (exit $testExit). Check the test output."
}
exit $testExit
```

## Everyday commands

| What you want to do | Command |
| --- | --- |
| Check which bot and chat are active | `tgs status` |
| Send a long or multiline UTF-8 report as text | `tgs --file report.txt` |
| Upload a document with a caption | `tgs --attach report.pdf --message "Weekly report"` |
| Send without a notification sound | `tgs --silent "Backup finished."` |
| Hide the source and computer name from the message | `tgs --no-label "The report is ready."` |
| Set up a separate team chat | `tgs setup team --group` |
| Send to that team chat | `tgs --profile team "The release is live."` |
| See all delivery options | `tgs send --help` |

Put the command first, as in `tgs status --config settings.json`. To send the word “status” after options, use `tgs --no-label --message "status"` or `tgs --no-label -- status`.

### Text, formatting and files

Plain text can span multiple messages. Each part includes the source and device label unless you use `--no-label`. The default limit is ten parts. `--parse-mode html` and `--parse-mode markdown-v2` keep formatting intact by sending a single message. tgs checks the 32 KiB source limit and rejects clearly oversized literal text locally. Telegram validates the markup and the final length after parsing entities. [Telegram text limits](https://core.telegram.org/bots/api#sendmessage)

Use `--attach` for one nonempty regular file up to 50 MB. Telegram receives the file contents and basename. Optional positional text, `--message` or `--file` supplies a plain caption of up to 1,024 characters including the label. With no explicit text, tgs omits the caption and ignores stdin. For large uploads, allow more time with `--timeout 60`. [Telegram document uploads](https://core.telegram.org/bots/api#senddocument)

### Profiles and credentials

Run `tgs config path` to see the selected file. `tgs config list` shows saved profiles and `tgs status` checks the effective connection without sending a notification.

| Platform | Default file |
| --- | --- |
| Linux | `$XDG_CONFIG_HOME/tgs/config.json` when the directory is absolute, otherwise `~/.config/tgs/config.json` |
| macOS | `~/Library/Application Support/tgs/config.json` |
| Windows | `%APPDATA%\tgs\config.json` |

For ordinary sends, the first available value in each row wins. Each setting is independent. A token or chat exported in the shell can affect every profile.

| Setting | Explicit choice | Environment | Fallback |
| --- | --- | --- | --- |
| File | `--config` | `TGS_CONFIG` | Platform default |
| Profile | `--profile` or desktop selection | `TGS_PROFILE` | Saved default or the only profile |
| Token | — | `TGS_TOKEN` | Selected profile’s keyring entry or saved token |
| Destination | `--chat-id` | `TGS_CHAT_ID` | Selected profile’s saved chat |
| Source | `--source` | `TGS_SOURCE` | `tgs` |
| Device | `--device` | `TGS_DEVICE` | Hostname |

`--no-label` skips both label settings. Use `tgs bot use team` to change the saved default. Adding a profile keeps an existing route unless you choose to change it. With several profiles and no default, choose one explicitly.

By default, the JSON file contains your token in plain text. tgs creates private files (0600) and directories (0700) on Unix. On Windows, permissions are inherited from the parent directory. Use a private folder, especially with a custom path.

For credential storage, use `tgs setup --keyring`, select **Store token in the OS keyring** on desktop, or move an existing profile with `tgs config secure team`. This uses Secret Service on Linux, Keychain on macOS and Credential Manager on Windows. The JSON file retains a reference and the chat details. Token updates keep this protection. If the keyring is unavailable, unlock it or supply a temporary override. Earlier backups may still contain the original token.

New keyring entries belong to the resolved configuration file path. A symlink to that file works. If you move or copy the file, use `tgs config set PROFILE --config PATH` at the new location to enter the token again at the hidden prompt. Removing or rotating a copied profile leaves the original credential alone. `tgs config secure PROFILE` checks an existing credential and upgrades early, shared references. Older shared entries remain in the keyring because other copies may still need them.

If the keyring becomes unavailable after a profile change, the CLI exits successfully with a warning and desktop reloads the saved profiles. Unlock the keyring and run `tgs config cleanup CODE` with the code shown in the warning. Use the same `--config PATH` if you supplied one. The command checks for active references before removing the retired entry. You can repeat it safely.

For unattended jobs, supply `TGS_TOKEN` and `TGS_CHAT_ID` through the runner’s secret store or configure the account running the job. A desktop keyring may be unavailable in a background session.

### Exit codes and receipts

| Code | Meaning |
| ---: | --- |
| 0 | Success |
| 2 | Invalid arguments or input |
| 3 | Configuration, credential storage, filesystem or output failure |
| 4 | Telegram or network failure |

Use `--output json` for a scripted receipt. Success goes to stdout and errors go to stderr. On failure, `message_ids` lists confirmed deliveries. If `delivery_unknown` is true, Telegram may also have accepted the last part. Check the chat before retrying. An output failure can happen after delivery.

### Verify downloads

For releases with signed GitHub attestations, run `gh attestation verify ARCHIVE --repo wanted80/tgs` with the downloaded archive’s filename. You can also check the matching `.sha256` file. [Verifying GitHub attestations](https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/use-artifact-attestations)

[Contributing](CONTRIBUTING.md) · [MIT license](LICENSE)
