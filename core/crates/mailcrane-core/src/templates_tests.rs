//! Templates (#253): every store path, the limits and Undo.

use super::*;
use mailcrane_store::TemplateFields;
use proptest::prelude::*;

type R = Result<(), Box<dyn std::error::Error>>;

fn span(text: &str, bold: bool, italic: bool, link: Option<&str>) -> Span {
    Span {
        text: text.into(),
        bold,
        italic,
        link: link.map(Into::into),
    }
}

/// Every style a body can have, typed out.
fn every_style() -> RichDoc {
    RichDoc {
        blocks: vec![
            Block::Paragraph(vec![
                span("Thanks for ", false, false, None),
                span("writing", true, false, None),
                span(", see ", false, true, None),
                span("the page", false, false, Some("https://example.org/p")),
            ]),
            Block::BulletList(vec![
                vec![span("one", true, true, None)],
                vec![span("two", false, false, None)],
            ]),
            Block::NumberedList(vec![vec![span("first", false, false, None)]]),
        ],
    }
}

fn input(name: &str) -> TemplateInput {
    TemplateInput {
        name: name.into(),
        subject: "Re: your order".into(),
        body_text: "Thanks for writing, see the page <https://example.org/p>".into(),
        rich: Some(every_style()),
    }
}

fn store() -> Store {
    Store::open_in_memory().expect("store")
}

#[test]
fn a_template_round_trips_every_field_and_style() -> R {
    let store = store();
    for name in ["Merci 🙏", "שלום וברכה", "مرحبا"] {
        let id = create(&store, &input(name), 100)?;
        let t = get(&store, id)?;
        assert_eq!(
            t,
            Template {
                id,
                name: name.into(),
                subject: "Re: your order".into(),
                body_text: "Thanks for writing, see the page <https://example.org/p>".into(),
                rich: Some(every_style()),
                created_at: 100,
                updated_at: 100,
            }
        );
    }
    // The stored JSON is the drafts' own form, so a template is as rich as a draft.
    let id = create(&store, &input("x"), 1)?;
    assert_eq!(
        store.get_template(id)?.ok_or("row")?.fields.body_rich,
        Some(crate::drafts::rich_to_json(&every_style()))
    );
    Ok(())
}

#[test]
fn a_plain_template_has_no_rich_body_and_rich_and_plain_are_both_kept() -> R {
    let store = store();
    let plain = create(
        &store,
        &TemplateInput {
            rich: None,
            ..input("Plain")
        },
        1,
    )?;
    assert_eq!(get(&store, plain)?.rich, None);
    // A rich body whose text differs from body_text: both are kept as given.
    let differs = create(
        &store,
        &TemplateInput {
            body_text: "something else".into(),
            ..input("Differs")
        },
        1,
    )?;
    let t = get(&store, differs)?;
    assert_eq!(t.body_text, "something else");
    assert_eq!(t.rich, Some(every_style()));
    Ok(())
}

#[test]
fn an_update_moves_updated_at_and_keeps_created_at() -> R {
    let store = store();
    let id = create(&store, &input("Old"), 100)?;
    update(
        &store,
        id,
        &TemplateInput {
            rich: None,
            ..input("New")
        },
        250,
    )?;
    let t = get(&store, id)?;
    assert_eq!(
        (t.name.as_str(), t.rich, t.created_at, t.updated_at),
        ("New", None, 100, 250)
    );
    Ok(())
}

#[test]
fn the_list_is_by_name_ignoring_case_then_in_order_of_creation() -> R {
    let store = store();
    let b = create(&store, &input("banana"), 1)?;
    let a2 = create(&store, &input("Apple"), 2)?;
    let a1 = create(&store, &input("apple"), 3)?;
    let a3 = create(&store, &input("Apple"), 4)?;
    let ids: Vec<_> = list(&store)?.into_iter().map(|t| t.id).collect();
    // Same name: allowed, oldest first.
    assert_eq!(ids, vec![a2, a1, a3, b]);
    Ok(())
}

#[test]
fn names_are_trimmed_and_counted_in_characters() -> R {
    let store = store();
    let id = create(&store, &input("  Hello  "), 1)?;
    assert_eq!(get(&store, id)?.name, "Hello");
    // 200 characters of 4 bytes each: allowed; 201: refused.
    let at_limit = "𝄞".repeat(MAX_NAME_CHARS);
    assert_eq!(at_limit.len(), 800);
    create(&store, &input(&at_limit), 1)?;
    let over = "𝄞".repeat(MAX_NAME_CHARS + 1);
    assert!(matches!(
        create(&store, &input(&over), 1),
        Err(TemplateError::NameTooLong)
    ));
    for empty in ["", "   ", "\t\n"] {
        assert!(matches!(
            create(&store, &input(empty), 1),
            Err(TemplateError::NameEmpty)
        ));
    }
    assert_eq!(list(&store)?.len(), 2, "nothing refused was stored");
    Ok(())
}

#[test]
fn bodies_over_their_limits_are_refused_and_nothing_is_stored() -> R {
    let store = store();
    let plain = |body: String| TemplateInput {
        body_text: body,
        rich: None,
        ..input("Big")
    };
    create(&store, &plain("a".repeat(64 * 1024)), 1)?;
    assert!(matches!(
        create(&store, &plain("a".repeat(64 * 1024 + 1)), 1),
        Err(TemplateError::BodyTooLarge)
    ));
    let huge_rich = TemplateInput {
        body_text: "short".into(),
        rich: Some(RichDoc {
            blocks: vec![Block::Paragraph(vec![span(
                &"b".repeat(256 * 1024),
                false,
                false,
                None,
            )])],
        }),
        ..input("Rich")
    };
    assert!(matches!(
        create(&store, &huge_rich, 1),
        Err(TemplateError::BodyTooLarge)
    ));
    // An update over the limit leaves the template as it was.
    let id = create(&store, &input("Kept"), 1)?;
    assert!(matches!(
        update(&store, id, &plain("a".repeat(64 * 1024 + 1)), 2),
        Err(TemplateError::BodyTooLarge)
    ));
    assert_eq!(get(&store, id)?.updated_at, 1);
    assert_eq!(list(&store)?.len(), 2);
    Ok(())
}

#[test]
fn the_subject_loses_line_breaks_and_is_one_header_line_long() -> R {
    let store = store();
    let id = create(
        &store,
        &TemplateInput {
            subject: "Re: a\r\nBcc: evil@example.net\n".into(),
            ..input("S")
        },
        1,
    )?;
    assert_eq!(get(&store, id)?.subject, "Re: aBcc: evil@example.net");
    let long = |n: usize| TemplateInput {
        subject: "s".repeat(n),
        ..input("S")
    };
    create(&store, &long(998), 1)?;
    assert!(matches!(
        create(&store, &long(999), 1),
        Err(TemplateError::SubjectTooLong)
    ));
    Ok(())
}

#[test]
fn nul_bytes_and_control_characters_in_the_name_are_refused() -> R {
    let store = store();
    let bad = [
        input("a\0b"),
        input("line\u{7}"),
        TemplateInput {
            subject: "x\0".into(),
            ..input("S")
        },
        TemplateInput {
            body_text: "x\0".into(),
            ..input("S")
        },
        TemplateInput {
            rich: Some(RichDoc {
                blocks: vec![Block::BulletList(vec![vec![span(
                    "x\0", false, false, None,
                )]])],
            }),
            ..input("S")
        },
        TemplateInput {
            rich: Some(RichDoc {
                blocks: vec![Block::Paragraph(vec![span(
                    "x",
                    false,
                    false,
                    Some("https://a\0.example"),
                )])],
            }),
            ..input("S")
        },
    ];
    for t in bad {
        assert!(
            matches!(create(&store, &t, 1), Err(TemplateError::BadContent)),
            "{t:?}"
        );
    }
    assert!(list(&store)?.is_empty());
    Ok(())
}

#[test]
fn a_link_safe_link_refuses_is_not_stored_and_its_text_stays() -> R {
    let store = store();
    let doc = RichDoc {
        blocks: vec![
            Block::Paragraph(vec![
                span("click", false, false, Some("javascript:alert(1)")),
                span(" site", false, false, Some("https://example.org/")),
            ]),
            Block::BulletList(vec![vec![span("x", true, false, Some("data:text/html,x"))]]),
            Block::NumberedList(vec![vec![span("y", false, true, Some("JavaScript:y"))]]),
        ],
    };
    let kept = RichDoc {
        blocks: vec![
            Block::Paragraph(vec![
                span("click", false, false, None),
                span(" site", false, false, Some("https://example.org/")),
            ]),
            Block::BulletList(vec![vec![span("x", true, false, None)]]),
            Block::NumberedList(vec![vec![span("y", false, true, None)]]),
        ],
    };
    let id = create(
        &store,
        &TemplateInput {
            rich: Some(doc.clone()),
            ..input("J")
        },
        1,
    )?;
    let t = get(&store, id)?;
    assert_eq!(t.rich.as_ref(), Some(&kept));
    // Nor in the stored row itself, which a backup reads (#254).
    let raw = store
        .get_template(id)?
        .ok_or("stored")?
        .fields
        .body_rich
        .ok_or("rich")?;
    assert!(!raw.to_ascii_lowercase().contains("javascript"), "{raw}");
    assert!(!raw.contains("data:"), "{raw}");
    // An update drops it too.
    update(
        &store,
        id,
        &TemplateInput {
            rich: Some(doc),
            ..input("J")
        },
        2,
    )?;
    assert_eq!(get(&store, id)?.rich.as_ref(), Some(&kept));
    Ok(())
}

#[test]
fn a_stored_rich_body_that_cant_be_read_comes_back_as_plain_text() -> R {
    let store = store();
    for bad in [
        "",
        "{",
        "[]",
        "{\"blocks\":[{\"paragraph\":7}]}",
        &"[".repeat(5000),
    ] {
        let id = store.create_template(
            &TemplateFields {
                name: "Broken".into(),
                subject: String::new(),
                body_text: "plain".into(),
                body_rich: Some(bad.to_owned()),
            },
            1,
        )?;
        let t = get(&store, id)?;
        assert_eq!((t.body_text.as_str(), t.rich), ("plain", None));
    }
    Ok(())
}

#[test]
fn a_missing_template_is_not_found() -> R {
    let store = store();
    let gone = TemplateId(41);
    assert!(matches!(delete(&store, gone), Err(TemplateError::NotFound)));
    assert!(matches!(
        update(&store, gone, &input("x"), 1),
        Err(TemplateError::NotFound)
    ));
    assert!(matches!(get(&store, gone), Err(TemplateError::NotFound)));
    assert!(
        list(&store)?.is_empty(),
        "an update of nothing creates nothing"
    );
    Ok(())
}

#[test]
fn delete_then_restore_gives_back_the_same_list_and_id() -> R {
    let store = store();
    create(&store, &input("A"), 1)?;
    let b = create(&store, &input("B"), 2)?;
    update(&store, b, &input("B2"), 5)?;
    let before = list(&store)?;
    let deleted = delete(&store, b)?;
    assert_eq!(list(&store)?.len(), 1);
    // A template made meanwhile never takes the deleted one's id.
    let c = create(&store, &input("C"), 6)?;
    assert_ne!(c, b);
    delete(&store, c)?;
    restore(&store, &deleted)?;
    assert_eq!(list(&store)?, before);
    // Undo tapped twice changes nothing.
    restore(&store, &deleted)?;
    assert_eq!(list(&store)?, before);
    Ok(())
}

#[test]
fn no_template_call_makes_a_message_or_an_outbox_row() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    {
        let store = Store::open(&path)?;
        let id = create(&store, &input("A"), 1)?;
        update(&store, id, &input("B"), 2)?;
        list(&store)?;
        let t = delete(&store, id)?;
        restore(&store, &t)?;
    }
    let db = rusqlite::Connection::open(&path)?;
    for table in ["messages", "outbox", "drafts", "pending_ops"] {
        let n: i64 = db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?;
        assert_eq!(n, 0, "{table}");
    }
    Ok(())
}

fn any_span() -> impl Strategy<Value = Span> {
    (
        "[^\\x00]{0,20}",
        any::<bool>(),
        any::<bool>(),
        proptest::option::of("[a-z]{1,8}:[^\\x00]{0,12}"),
    )
        .prop_map(|(text, bold, italic, link)| Span {
            text,
            bold,
            italic,
            link,
        })
}

fn any_doc() -> impl Strategy<Value = RichDoc> {
    let spans = || proptest::collection::vec(any_span(), 0..4);
    let items = || proptest::collection::vec(spans(), 0..3);
    proptest::collection::vec(
        prop_oneof![
            spans().prop_map(Block::Paragraph),
            items().prop_map(Block::BulletList),
            items().prop_map(Block::NumberedList),
        ],
        0..4,
    )
    .prop_map(|blocks| RichDoc { blocks })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn any_name_and_rich_body_round_trip(
        name in "[^\\x00-\\x1f\\x7f-\\x9f]{1,40}",
        subject in "[^\\x00\\r\\n]{0,40}",
        rich in proptest::option::of(any_doc()),
    ) {
        prop_assume!(!name.trim().is_empty());
        let store = store();
        let input = TemplateInput { name: name.clone(), subject: subject.clone(), body_text: "b".into(), rich: rich.clone() };
        let id = create(&store, &input, 7).expect("created");
        let t = get(&store, id).expect("read");
        prop_assert_eq!(t.name, name.trim());
        prop_assert_eq!(t.subject, subject);
        // Links `safe_link` refuses are dropped on the way in; the rest is
        // kept as given.
        prop_assert_eq!(t.rich, rich.as_ref().map(safe_links));
    }
}
