<p align="center">
  <img src="src/assets/logo.svg" width="112" alt="Coffer" />
</p>

<h1 align="center">Coffer</h1>

<p align="center">
  <strong>A calm, local home for every password, key and link your projects collect.</strong><br />
  Organised by project. Encrypted where it matters. Unlocked with Touch ID.
</p>

<p align="center">
  macOS · Local only · No account · No cloud
</p>

---

Every project comes with its own pile of credentials: a hosting login, a staging password, three API keys, the client's VPN code, a dashboard URL you can never find. Coffer gives each project one place for all of it, keeps the sensitive parts encrypted and masked, and stays out of your way. When you work with Claude, it can use Coffer too, without ever seeing a secret.

## Notes with secrets inside

Write a normal note and mark only the parts that matter. Everything else stays readable and searchable.

| You type | You get |
| --- | --- |
| `` `api.example.com` `` | A chip that copies on click |
| `` `!hunter2!` `` | A secret: encrypted at rest, masked on screen, with its own unhide and copy |
| `` `!!` `` | An empty secret, waiting to be filled in |
| A secure note | The whole body encrypted, shown only when you ask |

Notes are markdown, so headings, lists, tables, checklists and code blocks all work. Cmd+E and Cmd+P wrap the selection as copyable or secret, and Tab jumps back out. Empty secrets gather in one place, so nothing you meant to fill in gets forgotten.

## Everything in its place

- **Projects and folders.** Nest folders as deep as you like. Every project has a markdown overview for its links, contacts and notes, shown above its contents.
- **Pins.** Pin the things you reach for every day. They sit at the top of the sidebar, in the order you drag them into.
- **Tags.** Tag notes with paths like `env/prod` or `cloud/aws`. Nested tags group themselves.
- **Drag and drop.** Move notes and folders between folders and projects. Each move asks before it happens.
- **Back and forward.** Get back to where you were with the arrows, Cmd+[ / Cmd+], or your mouse's side buttons.
- **Links.** Every project, folder, note and secret has a `coffer://` link that opens it in Coffer.

## Todos and payments

Keep a project's todos next to its credentials: general or per project, with an optional due date and a linked note. Payments track what each project costs, monthly, yearly or once, with price changes kept over time. Coffer shows what's due when and what each project costs, per currency.

## Find anything

Search notes, projects, folders and tags at once, note text included. Notes open right inside the results, so you can copy a value without losing your place. Paste a secret's handle or link and Coffer finds it.

## Locked means read-only

Opening Coffer asks for Touch ID (or your Mac password) and starts an unlock window, 10 minutes by default or until your screen locks. Inside it, unhiding and copying secrets is instant. When it ends, or your screen locks, or the Mac sleeps, Coffer becomes read-only: you can still browse, but secrets are masked again and every change asks for Touch ID first.

Copied secrets are kept out of clipboard history and cleared from the clipboard after 30 seconds, unless you say otherwise.

## Backups

Set a backup passphrase once and Coffer writes an encrypted backup of the whole vault, todos and payments included, to a folder you choose (iCloud Drive by default), a few seconds after your changes settle. One file per day.

- **Restore** a backup to get the whole vault back, on this Mac or another one. Coffer backs up what's there first.
- **Merge** projects in from a backup without touching the rest.
- **Masked copy.** Export the vault as plain markdown files with every secret replaced by a placeholder, edit them anywhere, and import the changes back. Secret values never leave the vault.

## Working with Claude

Coffer comes with an MCP server, so Claude (Claude Code, Claude Desktop or any MCP client) can look things up in your vault and keep it organised.

- **Secrets stay secret.** Claude never sees a secret's value. It sees a handle like `[s41]` with a link, and you copy the value in Coffer. The server never holds the encryption key.
- **Claude can organise.** With editing allowed, Claude can create, rename, retag, move, merge and split projects, folders, notes, todos and payments, and move secrets between notes by their handles.
- **Every change can be undone.** Each change Claude makes shows up in Coffer's Changes list with what it did, and one click undoes it. Deleted things wait in the Trash.

Turn it on in Settings → Integrations: "Allow MCP access" for reading, "Allow MCP to edit" for changes. The command to add Coffer to Claude Code is right there to copy. Both switches are off by default.

## Security

- **Encrypted where it matters.** Secure notes and inline secrets are encrypted with AES-256-GCM. The key is created on first launch and kept in your macOS Keychain.
- **Readable where it helps.** Titles, folder names, tags and the non-secret parts of notes are stored unencrypted, so they can be browsed and searched without unlocking.
- **Nothing leaves your Mac on its own.** No account, no server, no telemetry, and the app opens no network ports. If you connect Claude, what it reads goes to Claude like anything else you share with it, never a secret's value.
- **Keep a backup.** Without one, losing the Keychain item means losing the encrypted content. A backup opens with its passphrase alone, so set one up before storing anything you can't recreate.

## Install

Coffer is built from source for now.

**You need** macOS 12 or later, [Rust](https://rustup.rs), [Node.js](https://nodejs.org) 20+ and the Xcode Command Line Tools (`xcode-select --install`).

```sh
git clone https://github.com/abdullahbilici/Coffer.git
cd Coffer
npm install
npm run tauri build
```

Move `src-tauri/target/release/bundle/macos/Coffer.app` to `/Applications` and open it.

To sign the build with your own Apple certificate, pass its name (`security find-identity -v -p codesigning` lists them). A stable signature means macOS only asks once for Keychain access.

```sh
APPLE_SIGNING_IDENTITY="Apple Development: Your Name (TEAMID)" npm run tauri build
```

## Shortcuts

| Action | Shortcut |
| --- | --- |
| Search | Cmd+K or Cmd+F |
| Settings | Cmd+, |
| Save | Cmd+S |
| Make selection copyable | Cmd+E |
| Make selection secret | Cmd+P |
| Jump out of a chip while typing | Tab |
| Back / forward | Cmd+[ / Cmd+], or Cmd+Left / Cmd+Right |
| Close the current view | Esc |

Right-click any project, folder or note for more.

## Roadmap

- Safari AutoFill

## Built with

[Tauri](https://tauri.app), [React](https://react.dev), Rust and SQLite.
