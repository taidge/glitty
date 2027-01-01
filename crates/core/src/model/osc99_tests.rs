use super::*;

fn env() -> Env {
    Env {
        enabled: true,
        window_focused: false,
        terminal_visible: true,
    }
}

fn show(handler: &mut Osc99, data: &str) -> Shown {
    let mut effects = handler.handle(data, &env());
    assert_eq!(effects.len(), 1);
    let Effect::Show(shown) = effects.remove(0) else {
        panic!("expected Show")
    };
    shown
}

#[test]
fn separate_identifiers_and_anonymous_fragments_do_not_mix() {
    let mut h = Osc99::default();
    for data in [
        "i=x:d=0:p=title;Hello ",
        "d=0;anonymous",
        "i=y:p=buttons;One\u{2028}Two",
        "i=x:p=icon;unsupported",
        "i=x:p=title:d=0;world",
    ] {
        assert!(h.handle(data, &env()).is_empty());
    }
    let x = show(&mut h, "i=x:d=1:p=body;body;with;semicolons");
    assert_eq!(x.message, "Hello world: body;with;semicolons");
    let y = show(&mut h, "i=y;question");
    assert_eq!(y.buttons, ["One", "Two"]);
    let anonymous = show(&mut h, "p=body;answer");
    assert_eq!(anonymous.message, "anonymous: answer");
    assert_eq!(anonymous.id, None);
    assert_ne!(show(&mut h, ";again").key, anonymous.key);
    assert!(h.pending.is_empty());
}

#[test]
fn base64_decodes_per_fragment_and_utf8_only_on_completion() {
    let mut h = Osc99::default();
    assert_eq!(show(&mut h, "e=1;SGVsbG8=").message, "Hello");
    assert_eq!(show(&mut h, "e=1;SGVsbG8").message, "Hello");
    let bytes = "你好".as_bytes();
    let first = STANDARD.encode(&bytes[..2]);
    let last = STANDARD.encode(&bytes[2..]);
    assert!(h.handle(&format!("i=t:e=1:d=0;{first}"), &env()).is_empty());
    assert_eq!(show(&mut h, &format!("i=t:e=1;{last}")).message, "你好");
    for bad in ["not!base64", "/w=="] {
        h.handle("i=invalid:d=0;partial", &env());
        assert!(h.handle(&format!("i=invalid:e=1;{bad}"), &env()).is_empty());
        assert!(h.pending.is_empty());
    }
    assert_eq!(show(&mut h, "i=invalid;new").message, "new");
}

#[test]
fn plain_text_and_reply_fields_are_isolated_from_untrusted_content() {
    let mut h = Osc99::default();
    h.handle(
        "i=a-+_.,\x1b\\\x07:d=0;[[ ](http://z)Update](command:reload)",
        &env(),
    );
    h.handle(
        "i=a-+_.:p=body:d=0;[docs](https://example.org)\n\x1b\u{009c}\u{202e}Here",
        &env(),
    );
    let shown = show(
        &mut h,
        "i=a-+_.:a=report,-focus:c=1:p=buttons;[OK](command:unsafe)\u{2028}B\x07",
    );
    assert_eq!(shown.message, " Update: docs Here");
    assert_eq!(shown.buttons, ["OK", "B"]);
    assert_eq!(
        h.button(shown.key, 2),
        [
            Effect::Write("\x1b]99;i=a-+_.;2\x1b\\".into()),
            Effect::Close(shown.key),
        ]
    );
    assert_eq!(
        h.closed(shown.key),
        [Effect::Write("\x1b]99;i=a-+_.:p=close;\x1b\\".into())]
    );
    let nested = format!("{}消息{}", "[".repeat(8000), "](x)".repeat(8000));
    assert_eq!(plain(&nested), "消息");
    assert_eq!(
        plain("[a](no closing parenthesis"),
        "[a](no closing parenthesis"
    );
}

#[test]
fn filters_at_completion_and_never_replays_suppressed_fragments() {
    let mut h = Osc99::default();
    let disabled = Env {
        enabled: false,
        ..env()
    };
    h.handle("i=x:d=0;old", &env());
    for data in ["i=x;hidden", "p=?;", "p=alive;", "p=close:i=x;"] {
        assert!(h.handle(data, &disabled).is_empty());
    }
    let focused = Env {
        window_focused: true,
        ..env()
    };
    let hidden = Env {
        terminal_visible: false,
        ..env()
    };
    assert_eq!(show(&mut h, "i=x;new").message, "new");
    assert!(
        h.handle("i=blocked:o=unfocused:d=0;part", &hidden)
            .is_empty()
    );
    assert!(h.handle("i=blocked;end", &focused).is_empty());
    assert_eq!(show(&mut h, "i=blocked;visible").message, "visible");
    assert!(h.handle("o=invisible;hidden", &env()).is_empty());
    assert!(
        h.handle(
            "o=invisible;hidden",
            &Env {
                terminal_visible: false,
                ..focused
            }
        )
        .is_empty()
    );
    assert_eq!(h.handle("o=invisible;visible", &hidden).len(), 1);
    assert_eq!(h.handle("o=always;visible", &focused).len(), 1);
    assert_eq!(h.handle("o=unfocused;visible", &env()).len(), 1);
}

#[test]
fn metadata_uses_first_id_and_done_and_last_options() {
    let mut h = Osc99::default();
    h.handle(
        "i=first:i=second:d=0:d=1:u=0:w=73ms:a=report,-focus:c=1;title",
        &env(),
    );
    let shown = show(&mut h, "i=first:p=title:p=body:u=1:u=+2abc;body");
    assert_eq!(shown.id.as_deref(), Some("first"));
    assert_eq!(shown.message, "title: body");
    assert!(shown.warning);
    assert_eq!(shown.priority, Some(Priority::Urgent));
    assert_eq!(shown.auto_close_ms, Some(73));
    assert_eq!(
        h.closed(shown.key),
        [
            Effect::Write("\x1b]99;i=first;\x1b\\".into()),
            Effect::Write("\x1b]99;i=first:p=close;\x1b\\".into()),
        ]
    );
    for (value, priority) in [
        ("0", Some(Priority::Silent)),
        ("1", Some(Priority::Default)),
        ("-1", None),
        ("oops", None),
    ] {
        let shown = show(&mut h, &format!("u={value}:w=-1;title"));
        assert_eq!(shown.priority, priority);
        assert!(!shown.warning);
        assert_eq!(shown.auto_close_ms, None);
    }
    assert_eq!(
        show(&mut h, "w=99999999999;long").auto_close_ms,
        Some(MAX_TIMEOUT_MS)
    );
}

#[test]
fn query_alive_and_close_have_exact_protocol_replies() {
    let mut h = Osc99::default();
    show(&mut h, "i=b;B");
    show(&mut h, ";anonymous");
    let a = show(&mut h, "i=a:c=1:a=report;A");
    h.handle("i=draft:d=0;not shown", &env());
    assert_eq!(h.handle("i=q:p=?;ignored", &env()), [
        Effect::Write("\x1b]99;i=q:p=?:a=report,focus:c=1:o=always,unfocused,invisible:p=title,body,buttons,close,alive,?:u=0,1,2:w=1;\x1b\\".into())
    ]);
    assert_eq!(
        h.handle("p=alive;i=evil", &env()),
        [Effect::Write("\x1b]99;i=0:p=alive;b,a\x1b\\".into())]
    );
    assert!(h.handle("p=close;", &env()).is_empty());
    assert!(h.handle("i=draft:p=close;", &env()).is_empty());
    assert!(h.pending.is_empty());
    assert_eq!(h.handle("i=a:p=close;", &env()), [Effect::Close(a.key)]);
    assert!(h.handle("i=a:p=close;", &env()).is_empty());
    assert_eq!(
        h.closed(a.key),
        [Effect::Write("\x1b]99;i=a:p=close;\x1b\\".into())]
    );
    assert_eq!(
        h.handle("i=q:p=alive;", &env()),
        [Effect::Write("\x1b]99;i=q:p=alive;b\x1b\\".into())]
    );
    assert_ne!(show(&mut h, "i=a;fresh").key, a.key);
}

#[test]
fn activation_reports_once_and_validates_one_based_button_numbers() {
    let mut h = Osc99::default();
    h.handle("i=b:p=buttons;Yes\u{2028}No", &env());
    let key = show(&mut h, "i=b:a=report:c=1;Ready").key;
    for index in [0, 3, usize::MAX] {
        assert!(h.button(key, index).is_empty());
    }
    assert_eq!(
        h.button(key, 1),
        [
            Effect::Focus,
            Effect::Write("\x1b]99;i=b;1\x1b\\".into()),
            Effect::Close(key)
        ]
    );
    assert!(h.button(key, 2).is_empty());
    assert!(h.dismissed(key).is_empty());
    assert_eq!(
        h.closed(key),
        [Effect::Write("\x1b]99;i=b:p=close;\x1b\\".into())]
    );
    assert!(h.closed(key).is_empty());
    assert!(h.dismissed(key).is_empty());
    assert!(h.auto_closed(key).is_empty());
    let key = show(&mut h, "a=report;Click").key;
    assert_eq!(
        h.closed(key),
        [Effect::Focus, Effect::Write("\x1b]99;i=0;\x1b\\".into())]
    );
}

#[test]
fn updating_replaces_flags_buttons_and_timer_without_reusing_closed_keys() {
    let mut h = Osc99::default();
    let old = show(&mut h, "i=up:w=400:c=1:a=report;first");
    h.handle("i=up:d=0:u=2;second", &env());
    assert_eq!(
        h.handle("i=up:p=buttons:a=-report,-focus;Go", &env()),
        [Effect::Update(Shown {
            key: old.key,
            id: old.id.clone(),
            message: "second".into(),
            warning: true,
            priority: Some(Priority::Urgent),
            buttons: vec!["Go".into()],
            auto_close_ms: None,
        })]
    );
    assert!(h.auto_closed(old.key).is_empty());
    assert_eq!(h.button(old.key, 1), [Effect::Close(old.key)]);
    assert!(h.closed(old.key).is_empty());
    let fresh = show(&mut h, "i=up;third");
    assert_ne!(fresh.key, old.key);
    assert!(h.button(old.key, 1).is_empty());
    assert!(h.closed(old.key).is_empty());
}

#[test]
fn automatic_and_explicit_dismissal_never_activate() {
    let mut h = Osc99::default();
    for auto in [false, true] {
        let key = show(&mut h, "i=quiet:a=report:w=10:c=1;title").key;
        let result = if auto {
            h.auto_closed(key)
        } else {
            h.dismissed(key)
        };
        assert_eq!(result, [Effect::Close(key)]);
        assert!(h.auto_closed(key).is_empty());
        assert_eq!(
            h.closed(key),
            [Effect::Write("\x1b]99;i=quiet:p=close;\x1b\\".into())]
        );
    }
}

#[test]
fn active_and_pending_limits_allow_in_place_progress() {
    let mut h = Osc99::default();
    for n in 0..PENDING {
        h.handle(&format!("i=p{n}:d=0;x"), &env());
    }
    h.handle("d=0;overflow", &env());
    assert_eq!(h.pending.len(), PENDING);
    assert_eq!(show(&mut h, "i=p0;y").message, "xy");
    assert_eq!(h.pending.len(), PENDING - 1);
    for n in 1..ACTIVE {
        show(&mut h, &format!("i=n{n};test"));
    }
    assert!(h.handle(";overflow", &env()).is_empty());
    assert!(matches!(
        h.handle("i=n1;replace", &env()).as_slice(),
        [Effect::Update(_)]
    ));
    assert_eq!(h.active.len(), ACTIVE);
    let key = h.active[0].key;
    h.closed(key);
    assert_ne!(show(&mut h, "i=fresh;ok").key, key);
}

#[test]
fn limits_reject_whole_messages_without_shifting_buttons_or_cutting_utf8() {
    let mut h = Osc99::default();
    let payload = "é".repeat(MESSAGE_BYTES / 2);
    assert_eq!(
        show(&mut h, &format!(";{payload}")).message.len(),
        MESSAGE_BYTES
    );
    assert!(h.handle(&format!("i=z:d=0;{payload}"), &env()).is_empty());
    assert!(h.handle("i=z:p=body;x", &env()).is_empty());
    assert!(h.pending.is_empty());
    assert!(
        h.handle(&format!("e=1;{}", STANDARD.encode(payload + "x")), &env())
            .is_empty()
    );
    assert!(
        h.handle(&format!("i={};too long", "a".repeat(ID_BYTES + 1)), &env())
            .is_empty()
    );
    assert!(
        h.handle(&format!("{};no", "m".repeat(METADATA_BYTES + 1)), &env())
            .is_empty()
    );
    for labels in [
        "a\u{2028}\u{2028}b".to_owned(),
        "x\u{2028}".repeat(BUTTONS) + "x",
    ] {
        h.handle("i=z:d=0;question", &env());
        assert!(
            h.handle(&format!("i=z:p=buttons;{labels}"), &env())
                .is_empty()
        );
    }
    h.handle("i=z:d=0;question", &env());
    let labels = ["X"; BUTTONS].join("\u{2028}");
    assert_eq!(
        show(&mut h, &format!("i=z:p=buttons;{labels}"))
            .buttons
            .len(),
        BUTTONS
    );
}
