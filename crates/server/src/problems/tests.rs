use super::*;

fn refused(node: &str, text: &str) -> Refusals {
    let mut refusals = Refusals::default();
    refusals.refuse(node, text);
    refusals
}

fn announced(rx: &mut tokio::sync::broadcast::Receiver<ServerEvent>) -> usize {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter(|event| matches!(event, ServerEvent::NodeProblems { .. }))
        .count()
}

#[test]
fn problems_are_announced_only_when_they_change() {
    let engine = Engine::new(None);
    let mut rx = engine.subscribe_events();
    let board = ProblemBoard::default();

    board.settle(
        &engine,
        ProblemSource::Bind,
        &refused("dev", "Radio not open"),
    );
    board.settle(
        &engine,
        ProblemSource::Bind,
        &refused("dev", "Radio not open"),
    );
    assert_eq!(announced(&mut rx), 1);

    board.set(
        &engine,
        ProblemSource::Monitor,
        "mon",
        vec!["Failed".to_owned()],
    );
    board.set(
        &engine,
        ProblemSource::Monitor,
        "mon",
        vec!["Failed".to_owned()],
    );
    assert_eq!(announced(&mut rx), 1);
    assert_eq!(board.all().len(), 2);

    board.settle(&engine, ProblemSource::Bind, &Refusals::default());
    assert_eq!(announced(&mut rx), 1);
    assert_eq!(board.of("mon"), ["Failed"]);
    assert!(board.of("dev").is_empty());
}

#[test]
fn problems_of_nodes_that_left_are_dropped_once() {
    let engine = Engine::new(None);
    let board = ProblemBoard::default();
    board.set(
        &engine,
        ProblemSource::Monitor,
        "mon",
        vec!["Failed".to_owned()],
    );
    board.set(
        &engine,
        ProblemSource::Position,
        "rec",
        vec!["Busy".to_owned()],
    );
    let mut rx = engine.subscribe_events();

    board.retain(&engine, |node, _| node == "rec");
    board.retain(&engine, |node, _| node == "rec");
    assert_eq!(announced(&mut rx), 1);
    assert!(board.of("mon").is_empty());
    assert_eq!(board.of("rec"), ["Busy"]);
}

#[test]
fn a_pass_refusal_lands_on_its_node_and_clears_on_the_next_clean_pass() {
    let engine = Engine::new(None);
    let mut rx = engine.subscribe_events();
    let board = ProblemBoard::default();
    let refuse = |refusals: &mut Refusals| {
        let failed: Result<(), &str> = Err("No card");
        refusals.outcome(["card", "card"], failed);
    };

    board.pass(&engine, ProblemSource::Speaker, refuse);
    assert_eq!(board.of("card"), ["No card"]);
    assert_eq!(announced(&mut rx), 1);

    board.pass(&engine, ProblemSource::Speaker, refuse);
    assert_eq!(announced(&mut rx), 0, "an unchanged pass announced");

    board.pass(&engine, ProblemSource::Speaker, |_| {});
    assert!(board.of("card").is_empty());
    assert_eq!(announced(&mut rx), 1);
}

#[test]
fn a_pass_speaks_for_its_own_source_only() {
    let engine = Engine::new(None);
    let board = ProblemBoard::default();
    board.settle(
        &engine,
        ProblemSource::Bind,
        &refused("dev", "Radio not open"),
    );
    board.pass(&engine, ProblemSource::Recorder, |_| {});
    assert_eq!(board.of("dev"), ["Radio not open"]);
}

#[test]
fn a_scoped_pass_leaves_the_nodes_it_does_not_speak_for() {
    let engine = Engine::new(None);
    let board = ProblemBoard::default();
    let mut both = refused("fixed", "Lane busy");
    both.refuse("moved", "No lane");
    board.settle(&engine, ProblemSource::Placement, &both);

    board.settle(
        &engine,
        ProblemSource::Placement,
        &Refusals::over(["moved"]),
    );
    assert_eq!(board.of("fixed"), ["Lane busy"]);
    assert!(board.of("moved").is_empty());

    let mut elsewhere = Refusals::over(["moved"]);
    elsewhere.refuse("other", "No type");
    board.settle(&engine, ProblemSource::Placement, &elsewhere);
    assert_eq!(
        board.of("other"),
        ["No type"],
        "a refusal is always in scope"
    );
}
