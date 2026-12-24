//! Measures the search index's size on a synthetic mailbox (#2124):
//! `cargo run --release -p mailcrane-testkit --bin text_budget -- 10000 100000`
//! prints, for each message count and with no budget, the text bytes, the
//! database bytes added, the same per 1,000 messages and the factor.

use mailcrane_testkit::text_budget::Synthetic;

fn main() {
    let counts: Vec<usize> = std::env::args()
        .skip(1)
        .filter_map(|a| a.parse().ok())
        .collect();
    let counts = if counts.is_empty() {
        vec![10_000, 100_000]
    } else {
        counts
    };
    println!("messages  text_bytes  db_bytes_added  db_per_1000  factor");
    for n in counts {
        let mut mailbox = Synthetic::new(4, 2124).expect("store");
        mailbox.fill(n, 1_700_000_000, None, false).expect("fill");
        let s = mailbox.sizes(n).expect("sizes");
        println!(
            "{n}  {}  {}  {:.0}  {:.2}",
            s.text_bytes,
            s.db_bytes_added,
            s.db_per_thousand(),
            s.factor()
        );
    }
}
