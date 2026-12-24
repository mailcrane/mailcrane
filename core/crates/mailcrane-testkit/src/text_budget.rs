//! A synthetic mailbox for the search-text budget (#2124): the size of the
//! full-text index on a large mailbox, and the budget's enforcement on it.
//!
//! The mail is made up, with a fixed seed, so a run is repeatable. The sizes
//! follow [`MAIL_MIX`]; the words follow a Zipf-like law over a vocabulary of
//! [`VOCABULARY`] words, as natural text does, so the index has about the
//! shape a real mailbox gives it (many repeats of a few words, a long tail of
//! rare ones). The headers are made up too: they are indexed beside the text.

use mailcrane_store::{
    AccountId, Flags, FolderId, MessageId, NewAccount, NewFolder, NewMessageHeader, Security,
    Store, StoreError, TextState,
};
use std::path::{Path, PathBuf};

/// The size mix of the mail: the share in percent and the range in bytes of
/// the text, from the 80% of short mail to the 1% at the part cap (256 KiB).
pub const MAIL_MIX: [(u32, usize, usize); 4] = [
    (80, 1024, 4 * 1024),
    (15, 8 * 1024, 30 * 1024),
    (4, 60 * 1024, 120 * 1024),
    (1, 256 * 1024, 256 * 1024),
];

/// How many different words the made-up mail draws on.
pub const VOCABULARY: usize = 20_000;

/// A small seeded generator (xorshift64*): no dependency, the same numbers
/// for the same seed on every platform.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    /// A generator for `seed`.
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    /// The next number.
    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A number in `0..n` (`n` above 0).
    pub fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next_u64() % u64::try_from(n).unwrap_or(1)).unwrap_or(0)
    }

    /// A number in `0.0..1.0`.
    pub fn unit(&mut self) -> f64 {
        // 53 bits: the width of an f64's fraction.
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// The words of the made-up mail, with a Zipf-like weight: word `k` (from 1)
/// has weight `1/k`.
#[derive(Debug)]
pub struct Vocabulary {
    words: Vec<String>,
    cumulative: Vec<f64>,
}

impl Vocabulary {
    /// [`VOCABULARY`] pronounceable words of 3 to 10 letters.
    pub fn new(seed: u64) -> Self {
        const CONSONANTS: &[u8] = b"bcdfghjklmnprstvwz";
        const VOWELS: &[u8] = b"aeiou";
        let mut rng = Rng::new(seed);
        let mut words = Vec::with_capacity(VOCABULARY);
        let mut seen = std::collections::HashSet::new();
        while words.len() < VOCABULARY {
            let syllables = 2 + rng.below(3);
            let mut w = String::new();
            for _ in 0..syllables {
                w.push(char::from(CONSONANTS[rng.below(CONSONANTS.len())]));
                w.push(char::from(VOWELS[rng.below(VOWELS.len())]));
                if rng.below(3) == 0 {
                    w.push(char::from(CONSONANTS[rng.below(CONSONANTS.len())]));
                }
            }
            if seen.insert(w.clone()) {
                words.push(w);
            }
        }
        let mut total = 0.0;
        let cumulative = (1..=words.len())
            .map(|k| {
                total += 1.0 / k as f64;
                total
            })
            .collect();
        Self { words, cumulative }
    }

    fn word(&self, rng: &mut Rng) -> &str {
        let target = rng.unit() * self.cumulative.last().copied().unwrap_or(1.0);
        let at = self.cumulative.partition_point(|c| *c < target);
        &self.words[at.min(self.words.len() - 1)]
    }

    /// Text of about `len` bytes (a little over): words in sentences and
    /// paragraphs.
    pub fn text(&self, rng: &mut Rng, len: usize) -> String {
        let mut out = String::with_capacity(len + 16);
        let mut in_sentence = 0;
        while out.len() < len {
            let w = self.word(rng);
            if in_sentence == 0 {
                let mut chars = w.chars();
                if let Some(first) = chars.next() {
                    out.extend(first.to_uppercase());
                    out.push_str(chars.as_str());
                }
            } else {
                out.push_str(w);
            }
            in_sentence += 1;
            if in_sentence >= 6 + rng.below(12) {
                out.push_str(if rng.below(14) == 0 { ".\n\n" } else { ". " });
                in_sentence = 0;
            } else {
                out.push(' ');
            }
        }
        out
    }
}

/// The size of the text of one made-up message, by [`MAIL_MIX`].
pub fn mail_size(rng: &mut Rng) -> usize {
    let mut pick = u32::try_from(rng.below(100)).unwrap_or(0);
    for (share, low, high) in MAIL_MIX {
        if pick < share {
            return low + rng.below(high - low + 1);
        }
        pick -= share;
    }
    MAIL_MIX[0].1
}

/// A scratch directory removed on drop (no `tempfile` in this crate).
#[derive(Debug)]
pub struct ScratchDir(PathBuf);

impl ScratchDir {
    /// A new empty directory under the system's temporary one.
    pub fn new(tag: &str) -> std::io::Result<Self> {
        let mut seed = [0u8; 8];
        getrandom::fill(&mut seed).map_err(|e| std::io::Error::other(e.to_string()))?;
        let dir = std::env::temp_dir().join(format!(
            "mailcrane-{tag}-{}-{:016x}",
            std::process::id(),
            u64::from_le_bytes(seed)
        ));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    /// The directory.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A store with one account and `folders` folders, to fill with made-up mail.
#[derive(Debug)]
pub struct Synthetic {
    /// The store.
    pub store: Store,
    /// Its account.
    pub account: AccountId,
    /// Its folders.
    pub folders: Vec<FolderId>,
    /// Bytes the empty database holds, for what the mail adds to it.
    pub baseline_db_bytes: u64,
    vocabulary: Vocabulary,
    rng: Rng,
    _dir: ScratchDir,
}

/// One message a fill made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Made {
    /// Its row.
    pub id: MessageId,
    /// Its `internal_date`.
    pub date: i64,
    /// The bytes of its text, as the generator made it.
    pub text_bytes: usize,
}

/// What a fill produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sizes {
    /// Messages indexed.
    pub messages: usize,
    /// The UTF-8 bytes of text the index holds now.
    pub text_bytes: u64,
    /// Database bytes in use beyond the empty database.
    pub db_bytes_added: u64,
}

impl Sizes {
    /// Database bytes added per text byte.
    pub fn factor(&self) -> f64 {
        self.db_bytes_added as f64 / self.text_bytes.max(1) as f64
    }

    /// Database bytes added per 1,000 messages.
    pub fn db_per_thousand(&self) -> f64 {
        self.db_bytes_added as f64 * 1000.0 / self.messages.max(1) as f64
    }
}

impl Synthetic {
    /// An empty store with `folders` folders; `seed` fixes all the mail.
    pub fn new(folders: usize, seed: u64) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = ScratchDir::new("text-budget")?;
        let store = Store::open(dir.path().join("synthetic.db"))?;
        let account = store.insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: "alice".into(),
        })?;
        let mut ids = Vec::new();
        for n in 0..folders {
            ids.push(store.upsert_folder(&NewFolder {
                account_id: account,
                remote_name: format!("F{n}"),
                display_name: format!("F{n}"),
                delimiter: Some("/".into()),
                role: None,
                uidvalidity: Some(1),
                uidnext: Some(1),
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })?);
        }
        let baseline_db_bytes = store.used_database_bytes()?;
        Ok(Self {
            store,
            account,
            folders: ids,
            baseline_db_bytes,
            vocabulary: Vocabulary::new(seed),
            rng: Rng::new(seed ^ 0xA5A5),
            _dir: dir,
        })
    }

    /// Adds `count` messages, message `i` of the whole run dated `i`
    /// seconds after `start_date`, in folders round robin, with a header and
    /// the text of a size from [`MAIL_MIX`]. The text of each is indexed
    /// as a downloaded one would be. With `budget`, the oldest text is
    /// dropped after every batch of 500, as the prefetch job does; with
    /// `shuffle`, the order of the dates is mixed. Returns each
    /// message made, in the order it was made.
    pub fn fill(
        &mut self,
        count: usize,
        start_date: i64,
        budget: Option<u64>,
        shuffle: bool,
    ) -> Result<Vec<Made>, StoreError> {
        const BATCH: usize = 500;
        let mut dates: Vec<i64> = (0..count)
            .map(|i| start_date + i64::try_from(i).unwrap_or(0))
            .collect();
        if shuffle {
            for i in (1..dates.len()).rev() {
                let j = self.rng.below(i + 1);
                dates.swap(i, j);
            }
        }
        let mut made = Vec::with_capacity(count);
        let folders = self.folders.len();
        let mut uid = 1u32;
        for chunk in dates.chunks(BATCH) {
            let headers: Vec<NewMessageHeader> = chunk
                .iter()
                .enumerate()
                .map(|(k, date)| {
                    let subject = self.vocabulary.text(&mut self.rng, 40);
                    NewMessageHeader {
                        folder_id: self.folders[(made.len() + k) % folders],
                        // Unique across the run, so unique in every folder.
                        uid: uid + u32::try_from(k).unwrap_or(0),
                        message_id_header: Some(format!("<s{}-{k}@example.org>", made.len())),
                        in_reply_to: None,
                        references_json: "[]".into(),
                        thread_id: None,
                        subject: subject.trim().to_owned(),
                        from_name: Some(self.vocabulary.text(&mut self.rng, 12)),
                        from_addr: Some(format!("u{}@example.org", self.rng.below(5000))),
                        to_json: "[]".into(),
                        cc_json: "[]".into(),
                        date: *date,
                        internal_date: *date,
                        size: 0,
                        flags: Flags::default(),
                        keywords_json: "[]".into(),
                        has_attachments: false,
                        snippet: String::new(),
                        attachment_names: None,
                    }
                })
                .collect();
            uid += u32::try_from(chunk.len()).unwrap_or(0);
            let ids = self.store.upsert_message_headers(&headers)?;
            for (id, date) in ids.iter().zip(chunk) {
                let size = mail_size(&mut self.rng);
                let text = self.vocabulary.text(&mut self.rng, size);
                self.store
                    .index_text_part(*id, &text, TextState::TextPart)?;
                made.push(Made {
                    id: *id,
                    date: *date,
                    text_bytes: text.len(),
                });
            }
            if let Some(budget) = budget {
                self.store.enforce_text_budget(self.account, budget)?;
            }
        }
        Ok(made)
    }

    /// What the index holds and what it costs now.
    pub fn sizes(&self, messages: usize) -> Result<Sizes, StoreError> {
        Ok(Sizes {
            messages,
            text_bytes: self.store.indexed_text_bytes(self.account)?,
            db_bytes_added: self
                .store
                .used_database_bytes()?
                .saturating_sub(self.baseline_db_bytes),
        })
    }
}
