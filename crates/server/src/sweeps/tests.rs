use sdrmm_wire::{HuntNode, ScanSettings, ScannerNode, WatchedLane};

use super::*;

fn ack(error: Option<&str>) -> ControlAck {
    ControlAck {
        target: "ch".to_owned(),
        verb: Some(ControlVerb::Sweep),
        error: error.map(str::to_owned),
        sweep: None,
        outranked: false,
    }
}

#[test]
fn a_decoder_on_its_way_is_no_fault() {
    assert_eq!(fault(&[ack(Some(control::NOT_RUNNING))]), None);
    assert_eq!(fault(&[ack(None)]), None);
    assert_eq!(
        fault(&[ack(Some("Add a range"))]).as_deref(),
        Some("Add a range")
    );
}

#[test]
fn a_scanner_keeps_its_run_and_lockouts() {
    let mut body = NodeBody::Scanner(ScannerNode::default());
    assert!(kept(&mut body, Some(true), Some(&[1.0e8])));
    let NodeBody::Scanner(scanner) = &body else {
        panic!("still a scanner");
    };
    assert!(scanner.running);
    assert_eq!(scanner.settings.lockouts, [1.0e8]);
    assert!(!kept(&mut body, Some(true), Some(&[1.0e8])), "nothing new");
}

#[test]
fn a_hunt_keeps_its_run() {
    let mut body = NodeBody::Hunt(HuntNode::default());
    assert!(kept(&mut body, Some(true), None));
    assert_eq!(running(&body), Some(true));
    assert!(kept(&mut body, Some(false), None));
    assert_eq!(running(&body), Some(false));
}

#[test]
fn only_sweeping_nodes_take_a_sweep() {
    let scanner = NodeBody::Scanner(ScannerNode {
        settings: ScanSettings::default(),
        running: true,
    });
    let start = || action(&scanner, true).expect("a scanner starts");
    assert!(command(start(), &scanner).is_some());
    assert!(command(start(), &NodeBody::Map).is_none());
    assert_eq!(running(&NodeBody::Map), None);
}

#[test]
fn a_node_and_an_engine_that_agree_need_no_step() {
    let body = NodeBody::Scanner(ScannerNode {
        settings: ScanSettings::default(),
        running: true,
    });
    let live = started(&ScanSettings::default());
    assert_eq!(steps(&body, true, Some(Sweeping::Scan(&live))), None);
    assert_eq!(steps(&body, false, None), None);
}

#[test]
fn a_scan_the_node_started_or_stopped_takes_one_step() {
    let body = NodeBody::Scanner(ScannerNode::default());
    assert_eq!(
        steps(&body, true, None),
        Some(vec![NodeAction::Scan(ScanAction::Start)])
    );
    let live = started(&ScanSettings::default());
    assert_eq!(
        steps(&body, false, Some(Sweeping::Scan(&live))),
        Some(vec![NodeAction::Scan(ScanAction::Stop)])
    );
}

#[test]
fn an_edited_scan_is_restarted_since_a_scan_reads_its_settings_once() {
    let asked = ScanSettings {
        margin_db: 20.0,
        lockouts: vec![150e6],
        ..ScanSettings::default()
    };
    let body = NodeBody::Scanner(ScannerNode {
        settings: asked,
        running: true,
    });
    let live = started(&ScanSettings::default());
    assert_eq!(
        steps(&body, true, Some(Sweeping::Scan(&live))),
        Some(vec![
            NodeAction::Scan(ScanAction::Stop),
            NodeAction::Scan(ScanAction::Start),
        ])
    );
}

#[test]
fn what_the_engine_fills_in_is_not_an_edit() {
    let body = NodeBody::Scanner(ScannerNode {
        settings: ScanSettings::default(),
        running: true,
    });
    let live = started(&ScanSettings::default());
    assert!(!edited(&body, &live), "{live:?} came from the same node");
    assert!(!edited(&NodeBody::Map, &live), "only a scanner is edited");
}

fn started(settings: &ScanSettings) -> ScanSettings {
    ScanSettings {
        channel: 7,
        lane: Some(WatchedLane {
            device_set: 1,
            stream: 0,
        }),
        node: Some("scanner:1".to_owned()),
        measure_bw_hz: Some(12_500.0),
        ..settings.clone()
    }
}
