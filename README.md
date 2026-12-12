<p align="center">
  <img src="src/assets/logo.svg" width="112" alt="Coffer" />
</p>

<h1 align="center">Coffer</h1>

<p align="center">
  <strong>Claude organises your project secrets. It never sees them.</strong><br />
  A calm, local macOS vault for every password, key and link your projects collect.
</p>

<p align="center">
  macOS · Local only · Touch ID · Works with Claude over MCP
</p>

<p align="center">
  <img src=".github/assets/hero.gif" width="860" alt="Claude finds the Acme staging server in Coffer, answers with a secret handle, and opens Coffer, where the value is revealed with Touch ID" />
</p>

https://github.com/user-attachments/assets/f93b49d8-27ac-4b6f-afa2-784971d320f5

---

Every project comes with its own pile of credentials: a hosting login, a staging password, three API keys, the client's VPN code, a dashboard URL you can never find. Coffer gives each project one place for all of it, keeps the sensitive parts encrypted and masked, and lets Claude look things up and keep it tidy, without a single secret value ever reaching Claude.

## Claude reads the vault, not the secrets

Coffer ships with an MCP server, so Claude Code, Claude Desktop or any MCP client can use it. Ask Claude "how do I deploy the staging server?" and it searches your vault, reads the note, and answers with the host, the commands and a handle for the password, like `[s41]`. The value itself stays in Coffer.

- **Handles, never values.** Claude sees `[s41]` and a `coffer://` link. The MCP server never holds the encryption key, so it couldn't hand a value over if it wanted to.
- **"Show me."** Claude can bring Coffer to the front at the right note, with the secret pointed out. You reveal or copy it there, behind Touch ID.
- **Claude files things for you.** "Save these new Stripe credentials" becomes a tidy note with an empty field where the secret goes. Coffer opens at that field and you paste the value yourself.
- **Claude can organise.** With editing allowed, it creates, renames, retags, moves, merges and splits projects, folders, notes, todos and payments. Secrets move between notes by handle.
- **Every change can be undone.** Each change Claude makes is listed in Coffer's Changes with what it did, and one click undoes it. Deleted things wait in the Trash.

Turn it on in Settings → Integrations: "Allow MCP access" for reading, "Allow MCP to edit" for changes. Both are off by default, and the command that adds Coffer to Claude Code is right there to copy.

<p align="center">
  <img src=".github/assets/changes-dark.png" width="860" alt="Coffer's Changes list: the note Claude created, with its contents and an Undo button" />
</p>

## Notes with secrets inside

Write a normal note and mark only the parts that matter. Everything else stays readable and searchable.

| You type | You get |
| --- | --- |
| `` `api.example.com` `` | A chip that copies on click |
| `` `!hunter2!` `` | A secret: encrypted at rest, masked on screen, with its own unhide and copy |
| `` `!!` `` | An empty secret, waiting to be filled in |
| A secure note | The whole body encrypted, shown only when you ask |

Notes are markdown, so headings, lists, tables, checklists and code blocks all work. Cmd+E and Cmd+P wrap the selection as copyable or secret. Empty secrets gather in one place, so nothing you meant to fill in gets forgotten.

<p align="center">
  <img src=".github/assets/note-dark.png" width="860" alt="A server note in Coffer with copyable chips and a revealed secret" />
</p>

## Everything in its place

- **Projects and folders**, nested as deep as you like. Every project has a markdown overview for its links and contacts.
- **Pins** for the things you reach for every day, in the order you drag them into.
- **Tags** like `env/prod` or `cloud/aws`, grouped by their paths.
- **Drag and drop** notes and folders between folders and projects. Each move asks before it happens.
- **Back and forward** with the arrows, Cmd+[ / Cmd+], or your mouse's side buttons.
- **Search** across notes, projects, folders and tags, note text included. Notes open right in the results.
- **Todos and payments** per project: what's due, and what each project costs, per currency.
- **Links.** Every project, folder, note and secret has a `coffer://` link that opens it in Coffer.

<p align="center">
  <img src=".github/assets/project-light.png" width="860" alt="A project page in Coffer: overview, folders and notes" />
</p>

## Locked means read-only

Opening Coffer asks for Touch ID (or your Mac password) and starts an unlock window, 10 minutes by default or until your screen locks. Inside it, unhiding and copying secrets is instant. When it ends, or your screen locks, or the Mac sleeps, Coffer becomes read-only: you can still browse, but secrets are masked again and every change asks for Touch ID first.

Copied secrets are kept out of clipboard history and cleared from the clipboard after 30 seconds.

## Security, in plain words

- **Encrypted where it matters.** Secure notes and inline secrets are encrypted with AES-256-GCM. The key is created on first launch and kept in your macOS Keychain.
- **Readable where it helps.** Titles, folder names, tags and the non-secret parts of notes are stored unencrypted, so they can be browsed and searched without unlocking.
- **Nothing leaves your Mac on its own.** No account, no server, no telemetry, and the app opens no network ports. If you connect Claude, what it reads goes to Claude like anything else you share with it, never a secret's value.
- **Backups you control.** Set a passphrase and Coffer writes one encrypted backup a day to a folder you choose. Without a backup, losing the Keychain item means losing the encrypted content.

## Backups and masked copies

- **Restore** a backup to get the whole vault back, on this Mac or another one.
- **Merge** projects in from a backup without touching the rest.
- **Masked copy.** Export the vault as plain markdown with every secret replaced by a placeholder, edit it anywhere, and import the changes back. Secret values never leave the vault.

## Install

Coffer is built from source for now. You need macOS 12 or later, [Rust](https://rustup.rs), [Node.js](https://nodejs.org) 20+ and the Xcode Command Line Tools (`xcode-select --install`).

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

## License

[MIT](LICENSE)
