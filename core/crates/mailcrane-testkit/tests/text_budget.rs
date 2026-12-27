//! The search-text budget on a synthetic mailbox (#2124). Every test name
//! holds `text_budget`. The 500,000-message run is `#[ignore]`: run it with
//! `cargo test --release -p mailcrane-testkit --test text_budget -- --ignored`.

use mailcrane_testkit::text_budget::{Made, Synthetic};

const MIB: u64 = 1024 * 1024;
/// Database bytes per budget byte at 100,000 messages with the real budget,
/// as measured (`docs/search-index-size.md`), rounded up: the growth the
/// budget is allowed to cost, blanked text and headers included.
const FACTOR: f64 = 2.3;

type R = Result<(), Box<dyn std::error::Error>>;

#[test]
fn text_budget_two_thousand_messages_stay_within_a_small_budget() -> R {
    let budget = 5 * MIB;
    let mut mailbox = Synthetic::new(3, 7)?;
    mailbox.fill(2_000, 1_700_000_000, Some(budget), false)?;
    let sizes = mailbox.sizes(2_000)?;
    assert!(sizes.text_bytes <= budget, "{sizes:?}");
    // The text of 2,000 messages (about 22 MB) is far over 5 MiB, so the budget is full.
    assert!(sizes.text_bytes > budget / 2, "{sizes:?}");
    // The growth is checked at 100,000 messages: at this size the headers
    // of 2,000 messages are most of what the database holds.
    Ok(())
}

/// The messages kept are exactly the newest that fit, whatever order the
/// mail was indexed in, across folders.
#[test]
fn text_budget_keeps_exactly_the_newest_whatever_the_order() -> R {
    let budget = 2 * MIB;
    let mut mailbox = Synthetic::new(3, 11)?;
    let made = mailbox.fill(1_500, 1_700_000_000, Some(budget), true)?;
    let total: usize = made.iter().map(|m| m.text_bytes).sum();
    assert!(total as u64 > 3 * budget, "mail of 3 x the budget: {total}");

    let mut newest_first: Vec<&Made> = made.iter().collect();
    newest_first.sort_by_key(|m| std::cmp::Reverse(m.date));
    let mut kept_bytes = 0u64;
    let mut oldest_kept = i64::MAX;
    for m in &newest_first {
        let next = kept_bytes + m.text_bytes as u64;
        if next > budget {
            break;
        }
        kept_bytes = next;
        oldest_kept = m.date;
    }
    assert_eq!(
        mailbox.store.indexed_text_bytes(mailbox.account)?,
        kept_bytes
    );
    assert_eq!(
        mailbox.store.oldest_indexed_date(mailbox.account)?,
        Some(oldest_kept)
    );
    Ok(())
}

#[test]
#[ignore = "100,000 messages, a gigabyte of text: minutes even in release"]
fn text_budget_one_hundred_thousand_messages_stay_within_the_real_budget() -> R {
    let budget = 200 * MIB;
    let mut mailbox = Synthetic::new(4, 2124)?;
    mailbox.fill(100_000, 1_700_000_000, Some(budget), false)?;
    let sizes = mailbox.sizes(100_000)?;
    assert!(sizes.text_bytes <= budget, "{sizes:?}");
    assert!(
        sizes.db_bytes_added as f64 <= FACTOR * budget as f64 * 1.1,
        "{sizes:?}"
    );
    Ok(())
}

#[test]
#[ignore = "500,000 messages, minutes and gigabytes: for the measurement"]
fn text_budget_five_hundred_thousand_messages_stay_within_the_real_budget() -> R {
    let budget = 200 * MIB;
    let mut mailbox = Synthetic::new(4, 2124)?;
    mailbox.fill(500_000, 1_700_000_000, Some(budget), false)?;
    let sizes = mailbox.sizes(500_000)?;
    assert!(sizes.text_bytes <= budget, "{sizes:?}");
    Ok(())
}
