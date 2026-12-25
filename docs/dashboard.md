# Dashboard API

A small, read-only API for dashboards such as
[Homepage](https://gethomepage.dev): a workbook's totals, its open tasks and
the pages changed most recently.

## Keys

When Blockseq has a password (`BLOCKSEQ_PASSWORD`), a dashboard reads with a
dashboard key. Make one in **Settings → Security → Dashboard keys**: type
the dashboard's name and press **Create dashboard key**. The key is shown
once; copy it into the dashboard's settings.

Send it as an `X-Api-Key: <key>` header (or `Authorization: Bearer <key>`).
Keep it out of addresses: proxies log them.

| | |
|---|---|
| **Reads only** | A key opens the three addresses below and nothing else: it cannot read pages, change notes, manage keys or sign in |
| **Kept as a hash** | Only a hash of each key is stored (`dashboard-keys.json`, owner-only); a lost key is revoked and replaced |
| **Tied to the password** | Changing `BLOCKSEQ_PASSWORD` revokes every key, as it unpairs every device |
| **Wrong keys** | Count toward the same guess limit as wrong passwords |
| **Revocable** | Settings → Security lists each key with when it was last used, and Revoke |

Without a password every address is open to whoever can reach the server,
these included, and no key is needed. A signed-in browser can open the
addresses too, to see what a dashboard gets.

## Addresses

All are `GET` and answer JSON, with flat field names for a dashboard's
mappings. Each takes `?wb=<workbook>` like the rest of the API (Main
unless asked). "Today" is the server's day. Times are Unix seconds.

| Address | Gives |
|---|---|
| `/api/dashboard` | The workbook's totals, below |
| `/api/dashboard/tasks?status=open&limit=10&idle=Nothing+to+do` | `count` and `items`: tasks, journals newest first, then other pages by name. `status` is `open` (unfinished, the default), `done`, `all`, or one status word such as `DOING`. With `idle`, one item with that text when there are none |
| `/api/dashboard/recent?limit=10` | `items`: the pages changed most recently. `journals=false` leaves journal days out |

Lists answer at most `limit` items (1 to 50, 10 unless asked).

`/api/dashboard`:

| Field | |
|---|---|
| `workbook` | Its name |
| `pages`, `journals` | Pages that are not journals, and journal days, with something written |
| `blocks`, `words`, `favorites` | How many |
| `journal_today` | Blocks on today's journal |
| `tasks_open`, `tasks_done` | Unfinished tasks, and finished ones (statuses marked done, such as Done and Canceled) |
| `tasks_today` | Unfinished tasks on today's journal |
| `tasks_lingering` | Unfinished tasks on journals more than a week old |
| `status_<word>` | Tasks per status, one field each, named after its word in lower case with `-` as `_`: `status_todo`, `status_doing`, `status_in_review`… |
| `last_edit`, `last_edit_ago`, `last_edit_page` | When anything last changed, how long ago ("5 min ago"), and on which page |
| `workbooks`, `devices` | Workbooks, and paired devices |
| `version` | Blockseq's |

Each task item: `status` (its word), `status_label`, `text` (its first line
without the status word or link brackets), `page`, `journal_day`
(`yyyymmdd`, or `null` on other pages), `label` (the journal's day, such as
"Today" or "Mon 15 Dec", or the page's name) and `line` ("Todo · Call
Ada"). Each recent page: `name`, `journal`, `updated`, `label` ("3 h ago"),
`blocks`, `words` and `line`.

Encrypted blocks stay encrypted: their text is never in an answer.

## Homepage

In `services.yaml`, with Homepage's `customapi` widget. Keep the key in
Homepage's own secrets (`HOMEPAGE_VAR_…` in its environment), not in the
file:

```yaml
- Apps:
    - Blockseq:
        icon: /icons/blockseq.svg
        href: https://notes.example.org/
        description: Notes
        widgets:
          - type: customapi
            url: https://notes.example.org/api/dashboard
            refreshInterval: 60000
            headers:
              X-Api-Key: "{{HOMEPAGE_VAR_BLOCKSEQ_KEY}}"
            mappings:
              - field: pages
                label: pages
                format: number
              - field: journals
                label: journals
                format: number
              - field: tasks_open
                label: open tasks
                format: number
              - field: tasks_today
                label: today
                format: number
          - type: customapi
            url: https://notes.example.org/api/dashboard/tasks?idle=Nothing%20to%20do
            refreshInterval: 60000
            headers:
              X-Api-Key: "{{HOMEPAGE_VAR_BLOCKSEQ_KEY}}"
            display: dynamic-list
            mappings:
              items: items
              name: line
              label: label
              limit: 5
```

Swap `/tasks` for `/recent` (with `name: name`) for the pages changed last, and add
`?journals=false` to leave journal days out.
