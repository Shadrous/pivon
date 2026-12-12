use super::*;
fn call(name: &str, args: &str) -> PartialToolCall {
    PartialToolCall {
        name: name.into(),
        arguments: args.into(),
        ..Default::default()
    }
}
#[test]
fn reveal_only_the_routed_set() {
    let full = vec![
        json!({"function":{"name":"read_file"}}),
        json!({"function":{"name":"memory"}}),
    ];
    let mut first = full.clone();
    configure(&mut first, false, &progressive());
    assert_eq!(
        first.iter().map(name).collect::<Vec<_>>(),
        ["read_file", MORE, SUBMIT]
    );
    let tools = Some(Value::Array(first));
    assert_eq!(
        classify(&[call(MORE, "{}")], tools.as_ref(), false),
        Action::Expand
    );
    assert_eq!(
        classify(&[call("memory", "{}")], tools.as_ref(), false),
        Action::Invalid
    );
    let mut next = full;
    configure(&mut next, true, &progressive());
    assert_eq!(
        next.iter().map(name).collect::<Vec<_>>(),
        ["read_file", "memory", SUBMIT]
    );
}
#[test]
fn terminal_is_exclusive_and_forced_text_stays_native() {
    let mut defs = vec![];
    configure(&mut defs, false, &progressive());
    let tools = Value::Array(defs);
    let answer = || call(SUBMIT, r#"{"answer":"İyi günler"}"#);
    assert_eq!(
        classify(&[answer()], Some(&tools), false),
        Action::Answer("İyi günler".into())
    );
    assert_eq!(
        classify(&[answer(), answer()], Some(&tools), false),
        Action::Invalid
    );
    assert_eq!(classify(&[], Some(&tools), true), Action::Normal);
    assert_eq!(classify(&[answer()], Some(&tools), true), Action::Normal);
    for args in ["{}", r#"{"answer":" "}"#, r#"{"answer":"ok","extra":1}"#] {
        assert_eq!(
            classify(&[call(SUBMIT, args)], Some(&tools), false),
            Action::Invalid
        );
    }
}

fn progressive() -> PivonConfig {
    PivonConfig {
        progressive_tools: true,
        ..Default::default()
    }
}

#[test]
fn exposure_and_submission_are_independent() {
    for defer_tools in [true, false] {
        for structured in [true, false] {
            let config = PivonConfig {
                defer_tools,
                structured_answers: Some(structured),
                ..Default::default()
            };
            for expanded in [false, true] {
                let mut tools = vec![
                    json!({"function":{"name":"read_file"}}),
                    json!({"function":{"name":"read_result"}}),
                ];
                configure(&mut tools, expanded, &config);
                let names = tools.iter().map(name).collect::<Vec<_>>();
                assert_eq!(names.contains(&MORE), defer_tools && !expanded);
                assert_eq!(names.contains(&"read_file"), !defer_tools || expanded);
                assert_eq!(names.contains(&SUBMIT), structured);
                assert!(names.contains(&"read_result"));
                assert!(!names.contains(&"memory"));
            }
        }
    }
}
