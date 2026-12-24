# Search index size and the text budget

Issue #2124. The full-text index (`messages_fts`) holds each message's body
text. Without a limit it grows with the mailbox: on a large one the database
reaches gigabytes. Each account keeps at most `BODY_TEXT_BUDGET_BYTES`
(`mailcrane-core`, `sync/text_index.rs`) of text in the index: the UTF-8 bytes
of `messages_fts.body_text` over all its folders. Past it the oldest messages
by `internal_date` keep only their headers in the index (sender, recipients,
subject, attachment names) and their downloaded body; `messages.text_dropped`
says the text is missing.

## Measurement

`mailcrane-testkit`'s `text_budget` binary builds a synthetic mailbox, with a
fixed seed, indexes it with no budget and prints the sizes. Text sizes: 80% of
1-4 KiB, 15% of 8-30 KiB, 4% of 60-120 KiB, 1% of 256 KiB (about 11.3 KB on
average, more than the 8.1 KB per message QA saw on a real mailbox, so the
figures err high). Words follow a Zipf-like law over 20,000 words; headers
are made up and indexed too. `db bytes added` is
`(page_count - freelist_count) * page_size` beyond the empty database.

    cargo run --release -p mailcrane-testkit --bin text_budget -- 10000 100000

| messages | text bytes    | db bytes added | per 1,000 messages | factor |
|---------:|--------------:|---------------:|-------------------:|-------:|
|   10,000 |   113,419,858 |    172,191,744 |         17,219,174 |   1.52 |
|  100,000 | 1,132,812,521 |  1,711,611,904 |         17,116,119 |   1.51 |
|  500,000 | not run: the figures are linear and it needs about 9 GB of disk | | | |

The factor without a budget (database bytes per text byte) is 1.5 and does
not grow with the mailbox. With the budget on, the database also carries the
headers of every message and what the blanked text leaves behind, so the
growth is measured with it (`text_budget ... budget=200`, the budget dropping
the oldest text after every batch of 500 messages, as the job does):

| messages | text bytes  | db bytes added | factor (db / text) | db / budget |
|---------:|------------:|---------------:|-------------------:|------------:|
|   20,000 | 209,710,263 |    327,225,344 |               1.56 |        1.56 |
|  100,000 | 209,661,562 |    444,719,104 |               2.12 |        2.12 |

At 100,000 messages the index holds the newest 200 MiB of text and the
database has grown 424 MiB, more than the budget as the headers of the
messages that lost their text stay.

## The constant

424 MiB at 100,000 messages is under the 800 MiB limit, so the spec's 200 MiB
is kept. The growth beyond the budget is the headers and the pages the blanked
text leaves, about 1.5 MB per 1,000 messages once the budget is full (20,000 to 100,000 messages); the
mailbox's headers are not capped by this. The testkit's ignored test at
100,000 messages checks the growth stays within `2.3 x budget x 1.1`.

## What the budget does not do

- Blanking text frees pages inside the database file but doesn't shrink the
  file: SQLite reuses the pages, and a `VACUUM` is not run.
- A dropped message is not indexed again to fill room freed by a deletion: it
  stays dropped until its body is fetched again (the whole text is then indexed
  at once) or its bodies are forgotten. A dropped message whose body is already
  stored is not indexed again when opened.
- IMAP and JMAP share the gate in the background text job.
