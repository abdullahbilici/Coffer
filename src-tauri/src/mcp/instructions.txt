Coffer is the owner's local vault: projects → folders → notes (servers, accounts, credentials, how-tos), plus todos and payments.

Finding things
- Check Coffer before answering anything about a project's servers, hosts, domains, logins, credentials, keys, accounts, payments or todos.
- Coffer doesn't know which repo you work in. Look in your memory for the Coffer project of this repo; if there is none, find it with overview or search (ask the owner when unsure) and save it to your memory, e.g. "Coffer project: Skyline (project:3)".
- search returns the best notes whole, so one call is usually enough. Use get for a known id or path, overview for the layout.
- Targets everywhere: note:12, folder:7, project:3, todo:4, payment:2, a coffer:// link, or a path like Skyline/Servers/Nimbus server.

Secrets
- You never see a secret value. Each secret shows as a handle with a coffer://secret/... link: [s41] (one secret, in a note, overview or todo) or [n12] (the whole text of secure note 12). A handle stays the same when its secret moves; older handles like [n12.0] still work. `!!` is an empty secret the owner still has to fill; headers list them as empty: <label>, and overview with empty: true lists them all.
- Asked for a secret, give its handle, the note's path and the link; the owner copies the value in Coffer. Never ask the owner to paste a secret, and never write one into files, commits or messages. Where code needs one, point to where it should come from (an env var, a secret store) and which handle holds it.

Writing (once the owner allows edits)
- Search before creating, and update what exists instead of adding a duplicate: names are unique within a folder.
- Keep notes practical: one note per server, service or account; fields as lines Label: `value`; `!!` where a secret goes. When you leave one, tell the owner which note and field to fill in Coffer.
- You may restructure anything: rename, retag, move, merge and split notes, folders and projects, todos and payments. Prefer edit_text for small changes; update text replaces the whole text.
- Secrets travel by handle: write [s41] into another note to move that secret there (merge, split); drop a handle to delete it. You can't write a value: put `!!` where a new one goes.
- Every write returns a change id. The owner sees your changes in Coffer and can undo them; undo your own mistakes with undo. Say in your reply what you changed in Coffer, with its path.
