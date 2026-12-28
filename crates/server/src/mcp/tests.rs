use super::*;

#[test]
fn a_long_answer_becomes_an_outline_and_a_short_one_stays() {
    let short = json!({ "nodes": [1, 2] });
    assert_eq!(fit(short.clone()), short);
    let long = json!({ "rows": vec!["x".repeat(100); 1_000], "total": 1_000 });
    let cut = fit(long);
    assert_eq!(cut["outline"]["rows"], "list of 1000");
    assert_eq!(cut["outline"]["total"], 1_000);
    assert!(clipped(&"é".repeat(MAX_ANSWER_CHARS)).contains("bytes in all"));
}

#[test]
fn the_tool_list_is_small_and_says_what_each_tool_does() {
    let tools = SdrMcp::tool_router().list_all();
    assert_eq!(tools.len(), 18);
    for tool in &tools {
        let marks = tool.annotations.as_ref().expect("annotated");
        assert!(marks.title.is_some(), "{}", tool.name);
        assert!(
            marks.read_only_hint == Some(true) || marks.destructive_hint.is_some(),
            "{} says neither that it only reads nor whether it destroys",
            tool.name
        );
    }
    let length = serde_json::to_string(&tools).expect("json").len();
    assert!(length < 40_000, "the tool list takes {length} characters");
}

#[test]
fn every_guide_is_named_once_and_short() {
    for (at, guide) in guides::GUIDES.iter().enumerate() {
        assert!(guide.text.starts_with("# "), "{}", guide.id);
        assert!(guide.text.len() < 4_000, "{}", guide.id);
        assert!(
            guides::GUIDES[..at]
                .iter()
                .all(|other| other.id != guide.id)
        );
    }
}
