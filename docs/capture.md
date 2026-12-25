# Quick capture

One address that adds a line to the end of today's journal, for a capture
box on a dashboard, a script or a phone shortcut.

```sh
curl -X POST https://notes.example.com/api/capture \
  -H "X-Api-Key: $BLOCKSEQ_CAPTURE_KEY" \
  -H "Content-Type: application/json" \
  -d '{"text": "TODO call [[Ada]]"}'
```

It answers `201` with `{"ok": true, "page": "Dec 24th, 2026"}`. The journal
is made if the day has none yet. "Today" is the server's day, and the line
always goes to the Main workbook.

## The text

One block, up to 2,000 characters. Line breaks become spaces and a leading
`- ` is dropped. Everything else is ordinary Blockseq text: start with
`TODO ` for a task, and `[[links]]` and `#tags` work.

## Keys

When Blockseq has a password (`BLOCKSEQ_PASSWORD`), make a key in
**Settings → Security → Capture keys**. It is shown once. Send it as
`X-Api-Key: <key>` or `Authorization: Bearer <key>`, never in an address.

| | |
|---|---|
| **Adds only** | A key opens this one address: it cannot read, change or remove notes, read the dashboard, manage keys or sign in |
| **If it leaks** | Someone who can reach the server could add lines to your journal until you revoke it. There is no limit on how many |
| **Kept as a hash** | Only a hash of each key is stored (`capture-keys.json`, owner-only) |
| **Tied to the password** | Changing `BLOCKSEQ_PASSWORD` revokes every key |
| **Wrong keys** | Count toward the same guess limit as wrong passwords |

Other websites can't post to it from your browser (cross-site requests are
refused), so a web page's capture box needs a small service behind it that
holds the key and passes the line on. That also keeps the key out of the
page.

## When today's journal is open

An open tab shows the new line by itself. If you are in the middle of typing
in today's journal, Blockseq shows its usual conflict bar. **Keep mine**
replaces the page with your version, without the captured line; the line is
then in the page's history.

## Errors

| Status | Meaning |
|---|---|
| `400` | The text is empty or too long |
| `401` | Wrong or revoked key |
| `413` | The request is far too large |
| `429` | Too many wrong keys; try again later |
