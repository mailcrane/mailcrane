//! Validation tests for manual account setup. The tests against the
//! testkit's fake servers are in `tests/account_setup.rs`.

use super::*;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";

fn good_config() -> ManualAccountConfig {
    ManualAccountConfig {
        email: "alice@example.org".into(),
        display_name: "Alice Example".into(),
        imap: ServerConfig {
            host: "imap.example.org".into(),
            port: 993,
            security: Security::Tls,
        },
        smtp: ServerConfig {
            host: "smtp.example.org".into(),
            port: 465,
            security: Security::Tls,
        },
        username: USER.into(),
    }
}

fn err(field: Field, problem: FieldProblem) -> FieldError {
    FieldError { field, problem }
}

// ---- validation ---------------------------------------------------------

#[test]
fn good_config_validates() {
    assert_eq!(validate(&good_config()), Ok(()));
}

#[test]
fn host_validation_table() {
    use FieldProblem::*;
    let cases: &[(&str, Option<FieldProblem>)] = &[
        ("imap.example.org", None),
        ("192.0.2.1", None),
        ("localhost", None),
        ("", Some(Empty)),
        ("imap example.org", Some(ContainsSpace)),
        (" imap.example.org", Some(ContainsSpace)),
        ("imap.example.org\t", Some(ContainsSpace)),
        ("imaps://imap.example.org", Some(HasScheme)),
        ("https://imap.example.org", Some(HasScheme)),
        ("imap.example.org/inbox", Some(InvalidCharacters)),
        ("user@imap.example.org", Some(InvalidCharacters)),
        ("imap.example.org\0", Some(InvalidCharacters)),
    ];
    for (host, expected) in cases {
        for (field, set) in [(Field::ImapHost, true), (Field::SmtpHost, false)] {
            let mut config = good_config();
            if set {
                config.imap.host = (*host).into();
            } else {
                config.smtp.host = (*host).into();
            }
            let got = validate(&config);
            match expected {
                None => assert_eq!(got, Ok(()), "host {host:?}"),
                Some(problem) => {
                    assert_eq!(got, Err(vec![err(field, *problem)]), "host {host:?}")
                }
            }
        }
    }
}

#[test]
fn port_validation_table() {
    let cases: &[(u32, bool)] = &[
        (0, false),
        (1, true),
        (143, true),
        (65535, true),
        (65536, false),
        (100_000, false),
        (u32::MAX, false),
    ];
    for (port, ok) in cases {
        let mut config = good_config();
        config.imap.port = *port;
        config.smtp.port = *port;
        let got = validate(&config);
        if *ok {
            assert_eq!(got, Ok(()), "port {port}");
        } else {
            assert_eq!(
                got,
                Err(vec![
                    err(Field::ImapPort, FieldProblem::PortOutOfRange),
                    err(Field::SmtpPort, FieldProblem::PortOutOfRange),
                ]),
                "port {port}"
            );
        }
    }
}

#[test]
fn email_validation_table() {
    use FieldProblem::*;
    let cases: &[(&str, Option<FieldProblem>)] = &[
        ("alice@example.org", None),
        ("a.b+tag@mail.example.net", None),
        ("alice@localhost", None),
        ("", Some(Empty)),
        ("alice", Some(MalformedEmail)),
        ("alice@", Some(MalformedEmail)),
        ("@example.org", Some(MalformedEmail)),
        ("alice@@example.org", Some(MalformedEmail)),
        ("alice@bob@example.org", Some(MalformedEmail)),
        ("alice@.example.org", Some(MalformedEmail)),
        ("alice@example.org.", Some(MalformedEmail)),
        ("alice@example..org", Some(MalformedEmail)),
        ("al ice@example.org", Some(MalformedEmail)),
        (
            "alice@example.org\r\nBcc: x@example.com",
            Some(InvalidCharacters),
        ),
    ];
    for (email, expected) in cases {
        let mut config = good_config();
        config.email = (*email).into();
        let got = validate(&config);
        match expected {
            None => assert_eq!(got, Ok(()), "email {email:?}"),
            Some(problem) => assert_eq!(
                got,
                Err(vec![err(Field::Email, *problem)]),
                "email {email:?}"
            ),
        }
    }
}

#[test]
fn username_and_display_name_validation() {
    let mut config = good_config();
    config.username = String::new();
    assert_eq!(
        validate(&config),
        Err(vec![err(Field::Username, FieldProblem::Empty)])
    );
    config.username = "alice\r\nA1 LOGOUT".into();
    assert_eq!(
        validate(&config),
        Err(vec![err(Field::Username, FieldProblem::InvalidCharacters)])
    );

    let mut config = good_config();
    config.display_name = String::new();
    assert_eq!(validate(&config), Ok(()), "display name is optional");
    config.display_name = "Alice\r\nBcc: x@example.com".into();
    assert_eq!(
        validate(&config),
        Err(vec![err(
            Field::DisplayName,
            FieldProblem::InvalidCharacters
        )])
    );
}

#[test]
fn every_problem_is_reported_at_once() {
    let config = ManualAccountConfig {
        email: "nope".into(),
        display_name: String::new(),
        imap: ServerConfig {
            host: String::new(),
            port: 0,
            security: Security::Tls,
        },
        smtp: ServerConfig {
            host: "smtp://x".into(),
            port: 70000,
            security: Security::StartTls,
        },
        username: String::new(),
    };
    assert_eq!(
        validate(&config),
        Err(vec![
            err(Field::Email, FieldProblem::MalformedEmail),
            err(Field::ImapHost, FieldProblem::Empty),
            err(Field::ImapPort, FieldProblem::PortOutOfRange),
            err(Field::SmtpHost, FieldProblem::HasScheme),
            err(Field::SmtpPort, FieldProblem::PortOutOfRange),
            err(Field::Username, FieldProblem::Empty),
        ])
    );
}

#[test]
fn default_ports() {
    assert_eq!(default_port(Protocol::Imap, Security::Tls), 993);
    assert_eq!(default_port(Protocol::Imap, Security::StartTls), 143);
    assert_eq!(default_port(Protocol::Smtp, Security::Tls), 465);
    assert_eq!(default_port(Protocol::Smtp, Security::StartTls), 587);
}

#[test]
fn default_timeout_is_thirty_seconds_per_server() {
    assert_eq!(CHECK_TIMEOUT, Duration::from_secs(30));
    assert_eq!(SetupOptions::default().timeout, CHECK_TIMEOUT);
}

#[test]
fn errors_never_show_what_the_user_typed() {
    let printed = format!(
        "{} {:?}",
        AddAccountError::AuthFailed {
            server: Protocol::Imap
        },
        AddAccountError::Invalid(vec![err(Field::Password, FieldProblem::Empty)])
    );
    assert!(!printed.contains(PASSWORD));
    assert!(!printed.contains(USER));
}

#[test]
fn a_server_message_is_cleaned_before_it_can_be_shown() {
    // #885: bidi controls (a reversed URL), C0/C1 controls and DEL go; whitespace
    // runs collapse; the rest is kept as plain text.
    assert_eq!(
        server_message("  Sign in at \u{202E}lpmaxe.live\u{202C}\r\n\tnow\u{7f}\u{85}  ")
            .as_deref(),
        Some("Sign in at lpmaxe.live now")
    );
    assert_eq!(server_message(" \u{200E}\u{0}\t "), None);
    // Invisible format characters go too (#939 review).
    assert_eq!(
        server_message("exa\u{200B}mple.org\u{FEFF}/re\u{AD}set\u{2060}").as_deref(),
        Some("example.org/reset")
    );
    // And the other default-ignorables: variation selectors, tags (#1498).
    assert_eq!(
        server_message("exa\u{FE00}mple.org/re\u{E0100}set\u{E0041}\u{2065}").as_deref(),
        Some("example.org/reset")
    );
    // Except an emoji's own variation selector (#1498 review).
    assert_eq!(
        server_message("Welcome \u{2764}\u{FE0F} pay\u{FE0F}pal.com").as_deref(),
        Some("Welcome \u{2764}\u{FE0F} paypal.com")
    );
    let long = "a".repeat(500);
    let cut = server_message(&long).expect("kept");
    assert_eq!(cut.chars().count(), SERVER_MESSAGE_MAX_CHARS);
    assert!(cut.ends_with('…'));
    // A multi-byte character at the cut stays whole.
    let wide = server_message(&"é".repeat(300)).expect("kept");
    assert_eq!(wide.chars().count(), SERVER_MESSAGE_MAX_CHARS);
}

/// One hidden character of each class (#2502), written from Unicode's
/// Default_Ignorable_Code_Point list and the Cf category rather than from
/// `is_invisible`: alone, or mixed with spaces and bidi marks, the name has
/// nothing to show.
#[test]
fn a_name_of_only_invisible_characters_is_blank() {
    let hidden = [
        '\u{200B}',  // zero width space
        '\u{200C}',  // zero width non-joiner
        '\u{200D}',  // zero width joiner
        '\u{2060}',  // word joiner
        '\u{2064}',  // invisible plus
        '\u{FEFF}',  // BOM
        '\u{00AD}',  // soft hyphen
        '\u{034F}',  // combining grapheme joiner
        '\u{3164}',  // Hangul filler
        '\u{FFA0}',  // halfwidth Hangul filler
        '\u{115F}',  // Hangul choseong filler
        '\u{1160}',  // Hangul jungseong filler
        '\u{17B4}',  // Khmer vowel inherent aq
        '\u{180E}',  // Mongolian vowel separator
        '\u{E0041}', // tag latin capital A (supplementary plane)
        '\u{E007F}', // cancel tag
        '\u{E0100}', // variation selector 17
        '\u{FE0F}',  // variation selector 16
        '\u{0600}',  // Arabic number sign (Cf)
        '\u{FFF9}',  // interlinear annotation anchor (Cf)
    ];
    for c in hidden {
        assert!(name_is_blank(&c.to_string()), "{c:?}");
        assert!(name_is_blank(&format!(" {c}\u{200E} {c}\t")), "{c:?} mixed");
    }
    assert!(name_is_blank(&hidden.iter().collect::<String>()));
    assert!(name_is_blank(""), "empty stays blank");
    assert!(name_is_blank("   "));
    assert!(name_is_blank("\u{2028}\u{2029}"));
    // 10 000 hidden characters: still blank, and quick.
    assert!(name_is_blank(&"\u{200B}".repeat(10_000)));
}

/// Any visible character keeps a name, right-to-left names and an emoji
/// whose joiner and selector sit between visible characters included
/// (#2502). A hidden character next to visible text is kept as given.
#[test]
fn a_name_with_a_visible_character_is_not_blank() {
    for name in [
        "Ann",
        "\u{5B89}",
        "\u{0639}\u{0644}\u{064A}",
        "\u{1F469}\u{200D}\u{1F4BB}",
        "\u{2764}\u{FE0F}",
        ".",
        "-",
        "\u{200B}Bob",
        "\u{3164}x\u{3164}",
    ] {
        assert!(!name_is_blank(name), "{name:?}");
    }
    assert_eq!(name_to_store("\u{200B}Bob"), Ok("\u{200B}Bob".into()));
}

/// #1839: the check the app makes before Sign in with Google is the one the
/// save makes, name for name.
#[test]
fn the_sender_name_check_agrees_with_what_a_save_stores() {
    for name in [
        "Ann",
        " Ann ",
        "",
        "\u{200B}",
        "\u{3164}",
        "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}",
        "\u{0645}\u{06CC}\u{200C}\u{062E}\u{0648}\u{0627}\u{0647}\u{0645}",
        "\u{200F}\u{05D3}",
        "Ann \u{202E}moc",
        "Ann\u{200F}",
        "Ann\nBob",
        "Ann\u{7}",
    ] {
        let refused = name_to_store(name).is_err();
        assert_eq!(sender_name_problem(name).is_some(), refused, "{name:?}");
        if refused {
            assert_eq!(
                sender_name_problem(name),
                Some(FieldProblem::InvalidCharacters)
            );
        }
    }
    assert!(sender_name_problem("Ann \u{202E}moc").is_some());
    assert!(sender_name_problem("Ann\u{200F}").is_some());
    assert!(sender_name_problem("\u{200F}\u{05D3}").is_none());
}

#[test]
fn a_name_of_only_invisible_characters_is_stored_empty() {
    assert_eq!(name_to_store("\u{3164}"), Ok(String::new()));
    assert_eq!(name_to_store(" \u{200B}\u{E0041} "), Ok(String::new()));
    assert_eq!(name_to_store(" Ann "), Ok("Ann".into()));
}

/// Every single character is blank exactly when it is white space, a bidi
/// control or invisible (#2502).
#[test]
fn name_is_blank_sweep_over_every_char() {
    for c in '\0'..=char::MAX {
        let expected = c.is_whitespace()
            || mailcrane_mime::is_bidi_control(c)
            || mailcrane_mime::is_invisible(c);
        assert_eq!(name_is_blank(&c.to_string()), expected, "{c:?}");
    }
}
