use super::*;

#[test]
fn mdc_engine_trend_skips_the_cut_line() {
    let text = "PAGE 00001\nMDC REPORT: ENGINE TREND   \r\nWRITE OPTION: ACARS AUTO          \r\n\
        FILENAME: AC15435B.ETD \r\nTIME: 21:23 \r\nDATE: 30Nov2026 \r\n\
        MDC APPLICATION PN: 832-6207-426 \r\nMDC TABLES PN:      810-0042-115 \r\n\n\r\n\
        LEG:16073  DATE:30NOV26 TIME:21:22  \r\n\n------------------------------------\r\n\
        L N1                      82.1 %    \r\nL ITT                      720 C    \r\n\
        L FUEL FLOW               1";
    let r = parse(text).unwrap();
    assert_eq!(r.family, "mdc");
    assert_eq!(r.name.as_deref(), Some("MDC Engine Trend"));
    assert_eq!(r.timestamp, Some(1_796_073_780));
    assert_eq!(r.parameters.len(), 2);
    assert_eq!(
        r.parameters[0],
        Parameter {
            name: "L N1".into(),
            value: 82.1,
            unit: Some("%".into())
        }
    );
    assert_eq!(r.parameters[1].value, 720.0);
}

#[test]
fn mdc_faults() {
    let text = "MDC REPORT: CURRENT FAULTS\r\nFILENAME: AC15428L.CFM \r\nTIME: 16:57 \r\n\
        DATE: 30Nov2026 \r\n\r\n   ATA/LRU/STATUS/FAULT MESSAGE\r\n-----------------------------------\r\n\
        ATA33-42 NAVIGATION LIGHTS         \r\n R SEC NAV LT       DS26   \r\n  FAILED/WIRING      \r\n\
        \x20 BULB FAILED/OPEN CIRCUIT          \r\nEquation ID: B1-007838   \r\n\r\n\
        \x20       LRU DIAGNOSTIC DATA\r\n  252   AIRCRAFT DISCR L     084001\r\n";
    let r = parse(text).unwrap();
    assert_eq!(
        r.faults,
        vec![Fault {
            kind: "fault",
            code: Some("B1-007838".into()),
            ata_chapter: Some("33".into()),
            ata: Some("33-42".into()),
            system: Some("NAVIGATION LIGHTS".into()),
            lru: Some("R SEC NAV LT".into()),
            status: Some("FAILED/WIRING".into()),
            description: Some("BULB FAILED/OPEN CIRCUIT".into()),
            ..Default::default()
        }]
    );
}

#[test]
fn plf() {
    let text = "PLF 1 01DEC26 1151 QR A7-BIA QTR51F OTHH/EGPH BCG47-45LD-0080 C L 0457 01DEC26\r\n\
        FDE 34211500 A 1010 01DEC26\r\nMSG 3420113 A 0901 01DEC26 ER I 3 PL\r\n\
        DB LEFT AHRU SENSOR\r\nFRC 35322  \r\nEOR";
    let r = parse(text).unwrap();
    assert_eq!(r.tail.as_deref(), Some("A7-BIA"));
    assert_eq!(r.flight.as_deref(), Some("QTR51F"));
    assert_eq!(r.departure.as_deref(), Some("OTHH"));
    assert_eq!(r.timestamp, Some(1_796_125_860));
    assert_eq!(r.faults.len(), 2);
    assert_eq!(r.faults[0].kind, "fde");
    assert_eq!(r.faults[1].system.as_deref(), Some("Navigation"));
    assert_eq!(r.faults[1].lru.as_deref(), Some("LEFT AHRU SENSOR"));
}

#[test]
fn fde_list() {
    let r = parse("FDE1722401130ABZ\n17203907301   0   0\n17204507310   0   0\n").unwrap();
    assert_eq!(r.time.as_deref(), Some("17:22:40"));
    assert_eq!((r.month, r.day), (Some(11), Some(30)));
    assert_eq!(r.faults.len(), 2);
    assert_eq!(r.faults[1].code.as_deref(), Some("07310"));
}

#[test]
fn apm() {
    let text = "B03A     \r\nAPM     N47569          UAL1385 KIADKLAX011226070620,737789     ,BCG3AL2000002,\
        .776,,448.8,269.2,,,-26.68,,,33989,,,168073,,,2592,2598,,, 84.76, 84.77,,, 2.8,352.7,,,\
        0,0,,0,0,,0,0,0,0,0,0,,, 38.1748,,,-103.3712,,,-101.59\r\n";
    let r = parse(text).unwrap();
    assert_eq!(r.tail.as_deref(), Some("N47569"));
    assert_eq!(r.aircraft_type.as_deref(), Some("737789"));
    assert_eq!(r.timestamp, Some(1_796_108_780));
    assert_eq!(r.altitude_ft, Some(33989));
    assert_eq!((r.latitude, r.longitude), (Some(38.1748), Some(-103.3712)));
    let names: Vec<&str> = r.parameters.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "MACH",
            "TAS",
            "CAS",
            "TAT",
            "GROSS WEIGHT",
            "ENG 1 FUEL FLOW",
            "ENG 2 FUEL FLOW",
            "ENG 1 N1",
            "ENG 2 N1"
        ]
    );
}

#[test]
fn acmf_and_boeing_acms() {
    let r = parse(
        "ACMF230_CRUISE_20261201102500S.CSV\nACMF SNAPSHOT REPORT 2026DEC01 10:25:01\nA/C N307LH\n",
    )
    .unwrap();
    assert_eq!(r.report, "ACMF230");
    assert_eq!(r.name.as_deref(), Some("ACMF230 Cruise"));
    assert_eq!(r.tail.as_deref(), Some("N307LH"));

    let r = parse("ACM01ACM221ASB-16732 EVA272  RPLLRCTP011226  71CL053813 65803103EVA77P30\r\n")
        .unwrap();
    assert_eq!(r.report, "ACM221");
    assert_eq!(r.name.as_deref(), Some("ACMS 221 Climb"));
    assert_eq!(r.tail.as_deref(), Some("B-16732"));
    assert_eq!(r.timestamp, Some(1_796_103_493));
}

#[test]
fn ge_engine() {
    let r = parse("/ILNGE7X.TOF005UA N120211UAL945    261201081716EDDFKORD-1220504958").unwrap();
    assert_eq!(r.name.as_deref(), Some("GE Engine Takeoff"));
    assert_eq!(r.tail.as_deref(), Some("N12021"));
    assert_eq!(r.engine, Some(1));
    assert_eq!(r.flight.as_deref(), Some("UAL945"));
    let r = parse("/ILNGE7X.CLB103.N859GT5Y1GTI537    261130174645PANCZSPD+00007").unwrap();
    assert_eq!(r.tail.as_deref(), Some("N859GT"));
    assert_eq!(r.flight.as_deref(), Some("GTI537"));
}

#[test]
fn ual_and_delta() {
    let r = parse("HYDN27246011226KDENCYVR10862000 4000").unwrap();
    assert_eq!((r.day, r.month), (Some(1), Some(12)));
    let r =
        parse("PNM4G941N1375012010057 733170726050KMCIKIAHSCR1874461888674RBTL231\r\n").unwrap();
    assert_eq!(r.tail.as_deref(), Some("N13750"));
    assert_eq!(r.phase.as_deref(), Some("SCR1"));
    assert_eq!(r.aircraft_type.as_deref(), Some("4G941"));
    let r = parse("PNMN24202011215203227195919810KAUSKLAXCRS 3WB09890667875505SCRS401").unwrap();
    assert_eq!(r.phase.as_deref(), Some("CRS"));
    let r = parse("239N391DA108012 126 33350777 3371-11163329-16-44278 88AA-528 18920\r\n 275 5400051 6385003020)KLAXKMEM")
        .unwrap();
    assert_eq!(r.tail.as_deref(), Some("N391DA"));
    assert_eq!(r.time.as_deref(), Some("03:33:50"));
    assert_eq!((r.latitude, r.longitude), (Some(33.71), Some(-111.63)));
    assert_eq!(r.altitude_ft, Some(32900));
    assert_eq!(r.arrival.as_deref(), Some("KMEM"));
    assert!(parse("239N391DA108012 126 33996777 3371-11163329-16-44278 88KLAXKMEM").is_none());
    let r = parse("239N391DA108012 126 33350777 3371-11163329-16-44999 88KLAXKMEM").unwrap();
    assert!(r.parameters.iter().all(|p| !p.name.starts_with("WIND")));
}

#[test]
fn airbus() {
    let r = parse(
        "A320,016940,1,1,TB000000/REP019,00,00,1/CCG-EUYN,NOV30,204904,EGLL,EHAM,0048/C0TIA050BA210101",
    )
    .unwrap();
    assert_eq!(r.report, "REP019");
    assert_eq!(r.name.as_deref(), Some("Airbus ACMS Report 019"));
    assert_eq!(r.tail.as_deref(), Some("G-EUYN"));
    assert_eq!((r.month, r.day), (Some(11), Some(30)));
    assert_eq!(r.time.as_deref(), Some("20:49:04"));
    assert_eq!(r.flight.as_deref(), Some("0048"));

    let r = parse("A320,015096,1,1,TB000000/REP021,00,00,4/CCN368FR,DEC01,    ,    ,0000/C1XXXX")
        .unwrap();
    assert_eq!(r.tail.as_deref(), Some("N368FR"));
    assert_eq!(r.departure, None);
    assert_eq!(r.flight, None);

    let r = parse(
        "A321,004791,1,1,TB000000/REP230,00,00,1/\r\n          APU USAGE REPORT <230>\r\n\r\n\
         C1 VH-OYD DEC01 02.04.50 YPPH WADD 0110\r\n",
    )
    .unwrap();
    assert_eq!(r.name.as_deref(), Some("APU Usage Report"));
    assert_eq!(r.tail.as_deref(), Some("VH-OYD"));
    assert_eq!(r.flight.as_deref(), Some("0110"));

    let r = parse("A350,000354,1,1,TB000000/REP035,01,02;H01,035,01,02,4000,00066,.F-HREV,3,0,08,12,19,06,58,42,071/H02,KSFO LFPO,FBU711  ,S0285").unwrap();
    assert_eq!(r.tail.as_deref(), Some("F-HREV"));
    assert_eq!(r.flight.as_deref(), Some("FBU711"));
    assert_eq!((r.day, r.month), (Some(8), Some(12)));
    assert_eq!(r.timestamp, utc_epoch(2019, 12, 8, 6, 58, 42));

    let r = parse("A321,021092,2,2,TB000000/0,00000/I000000").unwrap();
    assert_eq!(r.name.as_deref(), Some("Airbus ACMS Report (part 2 of 2)"));
    assert_eq!((r.part, r.parts), (Some(2), Some(2)));
    assert_eq!(r.serial.as_deref(), Some("021092"));
    assert!(serde_json::to_value(&r).unwrap().get("report").is_none());
}

#[test]
fn airbus_apu_usage() {
    let r = parse(
        "A320,012329,1,1,TB000000/REP230,00,00,1/\r\n\r\n\r\n          APU USAGE REPORT <230>\r\n\r\n\
         \x20  ACID   DATE  UTC      FROM TO   FLT\r\nC1 VH-X3H NOV30 22.37.28 YSSY YBBN 0812\r\n\r\n\
         C2 ASN   AHRS  ACYC  APU START APU STOP\r\n    5615 23121 24024 214642    223728\r\n\r\n\
         C3 APU BURN   APU USAGE\r\n      87 kg      51 min\r\n\r\n",
    )
    .unwrap();
    assert_eq!(r.name.as_deref(), Some("APU Usage Report"));
    assert_eq!(r.tail.as_deref(), Some("VH-X3H"));
    assert_eq!(r.departure.as_deref(), Some("YSSY"));
    assert_eq!(r.flight.as_deref(), Some("0812"));
    assert_eq!(r.time.as_deref(), Some("22:37:28"));
    assert_eq!(
        r.apu,
        Some(Apu {
            serial: Some("5615".into()),
            hours: Some(23121),
            cycles: Some(24024),
            start: Some("214642".into()),
            stop: Some("223728".into()),
            fuel_burn_kg: Some(87),
            run_minutes: Some(51),
        })
    );
}

#[test]
fn airbus_apu_start_without_route() {
    let r = parse(
        "A320,010688,1,1,TB000000/REP229,00,00,1/\r\n\r\n          APU START REPORT <229>\r\n\r\n\
         \x20  ACID   DATE  UTC      FROM TO   FLT\r\nC1 VH-UVQ DEC01 04.36.23 ---- ---- ----\r\n\r\n\
         C2 ASN   AHRS  ACYC  APU START\r\n    2899 41137 41127 023829\r\n\r\n",
    )
    .unwrap();
    assert_eq!(r.tail.as_deref(), Some("VH-UVQ"));
    assert_eq!(r.departure, None);
    assert_eq!(r.flight, None);
    let a = r.apu.unwrap();
    assert_eq!(
        (a.hours, a.start.as_deref(), a.stop),
        (Some(41137), Some("023829"), None)
    );
}

#[test]
fn airbus_tables() {
    let cells = parse_airbus_tables(&[
        "C3 DOOR                      UTC CLOSED",
        "   L1                        233429",
        "   FWD Cargo                 230224",
        "",
    ]);
    let got: Vec<(usize, &str, &str)> = cells
        .iter()
        .map(|c| (c.row, c.name.as_str(), c.value.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            (0, "DOOR", "L1"),
            (0, "UTC CLOSED", "233429"),
            (1, "DOOR", "FWD Cargo"),
            (1, "UTC CLOSED", "230224"),
        ]
    );
}

#[test]
fn review_fixes() {
    let d = parse("239N12345108012 126 33350777 3371-11163329-16-44278 88KLAXKMEM").unwrap();
    assert_eq!(d.tail.as_deref(), Some("N12345"));
    assert_eq!(d.flight.as_deref(), Some("1080"));
    let cc = parse("A320,016940,1,1,TB000000/REP019,00,00,1/CCG-EUYN,NOV30,204904,    ,EHAM,0048/")
        .unwrap();
    assert_eq!(cc.departure, None);
    assert_eq!(cc.arrival.as_deref(), Some("EHAM"));
    let c1 = parse(
        "A320,010688,1,1,TB000000/REP229,00,00,1/\r\n          APU START REPORT <229>\r\n\r\n\
         C1 VH-UVQ DEC01 04.36.23\r\n\r\nC2 ASN   AHRS  ACYC  APU START\r\n    2899 41137 41127 023829\r\n",
    )
    .unwrap();
    assert_eq!(
        (c1.tail.as_deref(), c1.flight.as_deref()),
        (Some("VH-UVQ"), None)
    );
    assert_eq!(c1.apu.and_then(|a| a.hours), Some(41137));
    let mdc = parse("PAGE 00001\nMDC REPORT: ENGINE TREND\r\nTIME: 21:23\r\nDATE: 30Nov2026\r\nL FUEL FLOW               1").unwrap();
    assert!(mdc.parameters.is_empty());
}

#[test]
fn rejects_malformed_fields() {
    assert!(parse("FDE１722401130ABZ\n").is_none());
    assert!(parse("239N391DA１08012 126 33350777 3371-11163329-16-44278 88KLAXKMEM").is_none());
    let plf = parse(
        "PLF 1 01DEC26 1151 QR A7-BIA QTR51F OTHH/EGPH\r\nFDE 12345 A 1010 01DEC26\r\n\
         MSG 123456789 A 1010 01DEC26\r\nMSG 3420113 A 0901 01DEC26\r\nEOR",
    )
    .unwrap();
    assert_eq!(plf.faults.len(), 1);
    let mdc = parse("PAGE 00001\nMDC REPORT: ENGINE TREND\r\nTIME: 21::23\r\nDATE: 30Nov2026\r\n")
        .unwrap();
    assert_eq!(mdc.timestamp, None);
    assert!(parse("ACMF230_CRUISE_20261201102500S.CSV\nACMF SNAPSHOT REPORTING\n").is_none());
    let apm =
        parse("APM     N47569          UAL1385 KIADKLAX011226070620,737789,,NaN,,,,,,,,,inf,\r\n")
            .unwrap();
    assert!(apm.parameters.iter().all(|p| p.name != "MACH"));
    assert_eq!(apm.altitude_ft, None);
    let finite = parse(
        "APM     N47569          UAL1385 KIADKLAX011226070620,737789,,NaN,,,,,,,,,33989,\r\n",
    )
    .unwrap();
    assert_eq!(finite.altitude_ft, Some(33989));
    let c1 = parse(
        "A320,010688,1,1,TB000000/REP229,00,00,1/\r\nC1 VH-UVQ DEC01 24.00.00 YSSY YBBN 0418\r\n",
    )
    .unwrap();
    assert_eq!((c1.time, c1.departure.as_deref()), (None, Some("YSSY")));
    let cc = parse("A320,016940,1,1,TB000000/REP019,00,00,1/CCG-EUYN,NOV30,240000,EGLL,EHAM,0048/")
        .unwrap();
    assert_eq!((cc.time, cc.departure.as_deref()), (None, Some("EGLL")));
    assert_eq!(utc_epoch(1_000_000_000_000, 3, 1, 0, 0, 0), None);
}

#[test]
fn rejects_other_text() {
    for t in [
        "PAGE 00001\nHELLO",
        "PLF NOT A REPORT",
        "FDE INVALID",
        "FDE1722401330ABZ\n",
        "FDE2522401130ABZ\n",
        "APM x",
        "ACMF",
        "ACM01 x",
        "/ILNGE7X.TOF",
        "HYD",
        "PNM",
        "239 TEST",
        "A320,not",
    ] {
        assert!(parse(t).is_none(), "{t}");
    }
}

#[test]
fn wrapped_a330_delta_239() {
    let r = parse(
        "239025602001010156059\r\nR39/A33039,1,1\r\n239N820NW386 120126091421816 3831- 9457390-26-56273 59AG0516 30720 254 524 000 66620030W/XPHNLKDTW  681  693  70837984039",
    )
    .unwrap();
    assert_eq!(r.family, "airbus_acms");
    assert_eq!(r.report, "REP039");
    assert_eq!(r.aircraft_type.as_deref(), Some("A330"));
    assert_eq!(r.tail.as_deref(), Some("N820NW"));
    assert_eq!(r.flight.as_deref(), Some("386"));
    assert_eq!((r.latitude, r.longitude), (Some(38.31), Some(-94.57)));
    assert_eq!(r.time.as_deref(), Some("09:14:21"));
    assert!(parse("239025602001010156059\r\nR38/A33039,1,1\r\nX").is_none());
}

#[test]
fn delta_239_width_by_date() {
    let r = parse("239N12345100201000110110112000000001011102121212102112011000011201KLAXKMEM")
        .unwrap();
    assert_eq!(r.tail.as_deref(), Some("N1234"));
    assert_eq!(r.flight.as_deref(), Some("5100"));
}

#[test]
fn wrapped_a330_comma_c1() {
    let r = parse(
        "001014800301010734166\r\nR01/A33001,1,1\r\nC1,F-UJCS ,26NOV30,15.34.24,EHEH,EHEH,FAF4135   ,7000,379\r\nC2,009\r\n",
    )
    .unwrap();
    assert_eq!(r.report, "REP001");
    assert_eq!(r.tail.as_deref(), Some("F-UJCS"));
    assert_eq!(r.timestamp, Some(1796052864));
    assert_eq!(r.departure.as_deref(), Some("EHEH"));
    assert_eq!(r.flight.as_deref(), Some("FAF4135"));
}

#[test]
fn southwest_engine_snapshots() {
    let to = parse(
        "8X201,0240,B737-700,261130,WN2443,KSAN,KLAS,2833,SW2501\r\n15.25.41,TO,1690,-0008,092.2,.150,025.0,026.3,N3243.8,W11710.8,120640\r\n\r\n N1L   N2L   EGT    FF   TLA    VSV    VBV    PS3    T25    T3\r\n086.6,095.9,",
    )
    .unwrap();
    assert_eq!(to.family, "swa_engine");
    assert_eq!(to.name.as_deref(), Some("Engine Takeoff Report"));
    assert_eq!(to.timestamp, Some(1796052341));
    assert_eq!((to.latitude, to.longitude), (Some(32.73), Some(-117.18)));
    assert_eq!(to.altitude_ft, Some(-8));
    let names: Vec<String> = to
        .parameters
        .iter()
        .map(|p| format!("{}={}", p.name, p.value))
        .collect();
    assert_eq!(
        names,
        [
            "CAS=92.2",
            "MACH=0.15",
            "SAT=25",
            "TAT=26.3",
            "GROSS WEIGHT=120640",
            "ENG 1 N1L=86.6",
            "ENG 1 N2L=95.9"
        ]
    );
    let cr = parse(
        "7X773,8681,B737-800,261130,WN0845,KMDW,KTPA,2816,SW2501\r\n15.34.42,CR,0735,36986,254.7,.786,-53.3,-26.0,N3832.7,W08700.3,144280\r\n     N1  N1C  N1T  N1I N2  N2C  N2T  LPT\r\nENG1, 85,0.45,1.06,203, 91,0.12,0.07",
    )
    .unwrap();
    let engine: Vec<&str> = cr.parameters[5..].iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        engine,
        [
            "ENG 1 N1",
            "ENG 1 N1C",
            "ENG 1 N1T",
            "ENG 1 N1I",
            "ENG 1 N2",
            "ENG 1 N2C"
        ]
    );
}

#[test]
fn lru_configuration() {
    let r = parse(
        "CFG422002 1 30NOV26 1535 CZ B-1167 CSN320 YPPH/ZGGG BCG4F-45LD-0077 C L\r\nLRU Left 5 General Processor Module\r\nHW\r\nHWPN 182513-001 \r\nHWML 14                            \r\nHWSN 150903903\r\nSW\r\nLOC LS1876125 CCR",
    )
    .unwrap();
    assert_eq!(r.family, "lru_config");
    assert_eq!(r.tail.as_deref(), Some("B-1167"));
    assert_eq!(r.timestamp, utc_epoch(2026, 11, 30, 15, 35, 0));
    assert_eq!(
        r.lru,
        Some(Lru {
            name: "Left 5 General Processor Module".into(),
            ata: Some("42-20-02".into()),
            hardware_part_number: Some("182513-001".into()),
            hardware_serial_number: Some("150903903".into()),
            hardware_mod_level: Some("14".into()),
        })
    );
    let txt = parse(
        "CFG231500 1 01DEC26 0015 JQ VH-VKB JST48 RKSI/YSSY BCG4F-45LD-0077 C L\r\nLRU Left Satellite Receiver Transmitter\r\nTXT Hardware Part Number:\r\nTXT 822-2023-101\r\nTXT Serial Number:\r\nTXT 203108\r\nTXT Software Loc",
    )
    .unwrap();
    let lru = txt.lru.unwrap();
    assert_eq!(lru.hardware_part_number.as_deref(), Some("822-2023-101"));
    assert_eq!(lru.hardware_serial_number.as_deref(), Some("203108"));
}

#[test]
fn apu_start_and_dashed_mdc_page() {
    let r = parse(
        "APU START REPORT\r\n472#APU#30-1123:59:52#-031.5#035799#0.782#\r\n-----#-----.-#-----#-99#\r\n",
    )
    .unwrap();
    assert_eq!(r.family, "apu_start");
    assert_eq!((r.day, r.month), (Some(30), Some(11)));
    assert_eq!(r.altitude_ft, Some(35799));
    assert_eq!(r.apu.unwrap().start.as_deref(), Some("235952"));

    let mdc = parse(
        "2-115 \r\n\nATA/LRU/STATUS/      COMP-ID  DATE/\r\nFAULT MESSAGE/STORAGE  LEG    TIME\r\n---------------------  ----- -----\r\nATA21-31 CABIN PRESSURE CONTROL    \r\n SAFETY VLV1       V07     30Nov2026  \r\n  FAILED/WI",
    )
    .unwrap();
    assert_eq!(mdc.part, Some(2));
    assert_eq!(mdc.faults[0].ata.as_deref(), Some("21-31"));
    assert_eq!(mdc.faults[0].lru.as_deref(), Some("SAFETY VLV1"));
    assert!(parse("2-115 \r\nSOMETHING\r\n").is_none());
}

#[test]
fn round4_layouts() {
    let a = parse("A01/A31901,1,1/CCN712US,NOV30,151054,KCLT,KROC,2218/C106,00438,5000/").unwrap();
    assert_eq!(
        (a.report.as_str(), a.aircraft_type.as_deref()),
        ("REP001", Some("A319"))
    );
    assert_eq!(a.tail.as_deref(), Some("N712US"));
    assert!(parse("A38/A32138,1,1/C1TRP,153419,KBOS,KDFW,08,8,64238/").is_none());

    let joined = parse(
        "A321,121260,1,1,TB000000/REP019,01,01,4/CCN349DX,NOV30,160819,KMSP,KTPA,2301/C0TC#DFBF05/",
    )
    .unwrap();
    assert_eq!(joined.tail.as_deref(), Some("N349DX"));

    let e = parse(
        "<701>KER\r\n N785AVAVA120    ER 769301126094056SKBOEGLL3890948 C  3\r\n 409982503843-284 243957 -573804  339 318432\r\n",
    )
    .unwrap();
    assert_eq!(
        (e.tail.as_deref(), e.flight.as_deref()),
        (Some("N785AV"), Some("AVA120"))
    );
    assert_eq!(e.timestamp, Some(1796031656));
    assert_eq!(
        (e.latitude, e.longitude, e.altitude_ft),
        (Some(24.3957), Some(-57.3804), Some(40998))
    );
    assert_eq!(e.parameters[0].value, 0.843);
    assert_eq!(e.parameters[1].value, -28.4);

    let c = parse(
        "/BLVBOCR.\r\n\n\n\n A RPT15 PG1  L-ELECTRICAL REAL\r\n B OE-LRI 30NOV26 2359 CHG1542 KJFK/KIAD 685-2270-012 GE-508 DC\r\n 1    2   0 115\r\n",
    )
    .unwrap();
    assert_eq!(c.name.as_deref(), Some("Real-Time Parameters: ELECTRICAL"));
    assert_eq!(
        (c.report.as_str(), c.timestamp),
        ("RPT15", Some(1796083140))
    );

    let f = parse(
        "/BLVBOCR.\r\nACARS FAULT LIST (CURRENT LIST) PG 1 \r\n717   30NOV 1542 2968\r\n\r\nCFDIU//30NOV//1449//6395//252//ATC-1//ATC-2\r\n\r\nVIA-1//30NOV//1450//9451//250//DU-1 LOW BRIGHTNESS..\r\nDU-6 LOW BRIGHTNESS..\r\n\r\nEND OF RPT",
    )
    .unwrap();
    assert_eq!(f.family, "fault_list");
    assert_eq!(f.faults.len(), 4);
    assert_eq!(f.faults[3].reported_by, vec!["VIA-1".to_string()]);
    assert_eq!(
        f.faults[3].description.as_deref(),
        Some("DU-6 LOW BRIGHTNESS..")
    );

    let m = parse_mdc_continuation(
        " C  \r\nR OB L/E TEMP             -0.5 C  \r\nL OB WHEEL SPEED           0.0 KTS\r\nAPU TOTAL OPER HOURS   ------- HRS\r\nL SELECTED T2             2.75 C  \r\nLOB SLAT DIS PROX SFEC1      NEAR \r\nLIB SLATDISPROX ",
    )
    .unwrap();
    assert_eq!(m.parameters.len(), 3);
    assert_eq!(m.parameters[0].name, "R OB L/E TEMP");
    assert!(parse_mdc_continuation(
        "MACH             0804\r\nCAS              2730\r\nTAT              -210\r\nALT              35012\r\nGS FMC           4899\r\n"
    )
    .is_none());
}

#[test]
fn decoder_review_fixes() {
    let swa = parse(
        "8X201,0240,B737-700,261130,WN2443,KSAN,KLAS,2833,SW2501\r\n15.25.41,TO,1690,-0008,092.2,.150,025.0,026.3,N3243.8,W11710.8,120640\r\n N1L   N2L\r\n-,-\r\n86.6,9",
    )
    .unwrap();
    let names: Vec<&str> = swa.parameters.iter().map(|p| p.name.as_str()).collect();
    assert!(names.contains(&"ENG 2 N1L"));
    assert!(!names.contains(&"ENG 2 N2L"));
    let f = parse(
        "/BLVBOCR.\r\nACARS FAULT LIST (CURRENT LIST) PG 1 \r\n717   30NOV 1542 2968\r\n\r\nVIA-1//30NOV//1450//9451//250//DU-1 LOW BRIGHTNESS..\r\nEND OF RPT\r\nTRAILER\r\n",
    )
    .unwrap();
    assert_eq!(f.faults.len(), 1);
    let apu = parse("APU START REPORT\r\n472#APU#31-1123:59:52#-031.5#035799#0.782#\r\n").unwrap();
    assert_eq!((apu.day, apu.month), (None, None));
}

#[test]
fn coderabbit_round2_fixes() {
    assert_eq!(utc_epoch(-1, 1, 1, 0, 0, 0), None);
    assert!(utc_epoch(26, 1, 1, 0, 0, 0).is_some());

    let plf = parse(
        "PLF 1 01DEC26 1151 QR A7-BIA QTR51F OTHH/EGPH\r\nMSG 3420113 A 0901 01DEC26\r\n\
         FDE 12345 A 1010 01DEC26\r\nDB LEFT AHRU SENSOR\r\n",
    )
    .unwrap();
    assert_eq!(plf.faults.len(), 1);
    assert_eq!(plf.faults[0].lru, None);

    let to = parse(
        "8X201,0240,B737-700,261130,WN2443,KSAN,KLAS,2833,SW2501\r\n15.25.41,TO,1690,-0008,092.2,.150,025.0,026.3,N9100.0,W11760.0,120640\r\n",
    )
    .unwrap();
    assert_eq!((to.latitude, to.longitude), (None, None));
    assert_eq!(to.altitude_ft, Some(-8));

    let rep =
        parse("A320,016940,1,1,TB000000/REP019/CCG-EUYN,NOV30,204904,EGLL,EHAM,0048/").unwrap();
    assert_eq!(rep.report, "REP019");

    let f = parse(
        "/BLVBOCR.\r\nACARS FAULT LIST (CURRENT LIST) PG 1 \r\n717   30NOV 2460 2968\r\n\r\nCFDIU//30NOV//1449//6395//252//ATC-1\r\n",
    )
    .unwrap();
    assert_eq!((f.time, f.faults.len()), (None, 1));

    let a =
        parse("A01/A31901,1,1/\r\nCCN712US,NOV30,151054,KCLT,KROC,2218/C106,00438,5000/").unwrap();
    assert_eq!(a.tail.as_deref(), Some("N712US"));

    let mdc = parse(
        "239-115 \r\n\nATA/LRU/STATUS/      COMP-ID  DATE/\r\nFAULT MESSAGE/STORAGE  LEG    TIME\r\n---------------------  ----- -----\r\nATA21-31 CABIN PRESSURE CONTROL    \r\n SAFETY VLV1       V07     30Nov2026  \r\n  FAILED/WI",
    );
    assert_eq!(mdc.map(|m| m.family), Some("mdc"));

    let m = parse_mdc_continuation(
        "R OB L/E TEMP             -0.5 C  \r\nL OB WHEEL SPEED           0.0 KTS\r\nL SELECTED T2             2.75 C  \r\nAPU TOTAL OPER HOURS   ------- HRS\r\nLOB SLAT DIS PROX SFEC1      NEAR \r\n",
    )
    .unwrap();
    assert_eq!(m.parameters[0].name, "R OB L/E TEMP");
}

fn params(r: &MaintenanceReport) -> Vec<(String, f64, Option<String>)> {
    r.parameters
        .iter()
        .map(|p| (p.name.clone(), p.value, p.unit.clone()))
        .collect()
}

fn p(name: &str, value: f64, unit: Option<&str>) -> (String, f64, Option<String>) {
    (name.to_string(), value, unit.map(str::to_string))
}

#[test]
fn mdc_block_leg_header_and_engine_trend() {
    let r = parse_mdc_continuation(
        "LEG:05651  DATE:01DEC26 TIME:00:00  \r\n\n------------------------------------\r\n\
         L N1                      83.3 %    \r\nR N1                      83.3 %    \r\n\
         L N2                      86.9 %    \r\nR N2           ",
    )
    .unwrap();
    assert_eq!(r.leg.as_deref(), Some("05651"));
    assert_eq!(
        params(&r),
        vec![
            p("L N1", 83.3, Some("%")),
            p("R N1", 83.3, Some("%")),
            p("L N2", 86.9, Some("%"))
        ]
    );
}

#[test]
fn mdc_block_flex_delta_counters() {
    let r = parse_mdc_continuation(
        "TA 3            117      \r\nRA FLEX DELTA 4            434      \r\n\
         RA FLEX DELTA 5           2974      \r\nRA FLEX DELTA 6            165      \r\n\
         RA FLEX DELTA 7              0      \r\nLA FLEX AV DELTA N1       5",
    )
    .unwrap();
    assert_eq!(
        params(&r),
        vec![
            p("RA FLEX DELTA 4", 434.0, None),
            p("RA FLEX DELTA 5", 2974.0, None),
            p("RA FLEX DELTA 6", 165.0, None),
            p("RA FLEX DELTA 7", 0.0, None),
        ]
    );
}

#[test]
fn mdc_block_cut_first_row_is_not_named() {
    let r = parse_mdc_continuation(
        "AL AIR TEMP           -16.8 C    \r\nL FADEC BLEED STATUS      1040 INT  \r\n\
         R FADEC BLEED STATUS      1048 INT  \r\n",
    )
    .unwrap();
    assert_eq!(
        params(&r),
        vec![
            p("L FADEC BLEED STATUS", 1040.0, Some("INT")),
            p("R FADEC BLEED STATUS", 1048.0, Some("INT"))
        ]
    );
}

#[test]
fn mdc_block_sides_lb_rb() {
    let r = parse_mdc_continuation(
        "B MCT DURATION              0 MIN  \r\nRB HI-POWER                  0 CNT  \r\n\
         LA FLEX                   4069 CNT  \r\nLB FLEX                   4069 CNT  \r\n\
         LA FLEX DELTA 1            861      \r\nLA FLEX DELTA 2  ",
    )
    .unwrap();
    assert_eq!(
        params(&r),
        vec![
            p("RB HI-POWER", 0.0, Some("CNT")),
            p("LA FLEX", 4069.0, Some("CNT")),
            p("LB FLEX", 4069.0, Some("CNT")),
            p("LA FLEX DELTA 1", 861.0, None),
        ]
    );
}

#[test]
fn mdc_block_fault_started_in_previous_block() {
    let r = parse_mdc_continuation(
        " 08797  15:38\r\n  NO CONTROL/POS DISAGREE           \r\n\
         \x20 INTERMITNT: 0   FN5647     AIR   \r\nEquation ID: B1-006170   \r\n\n\
         \x20       LRU DIAGNOSTIC DATA\r\n       LRU NAME              DATA\r\n\
         \x20  DATA USED TO DETERMIN",
    )
    .unwrap();
    assert!(r.parameters.is_empty());
    assert_eq!(
        r.faults,
        vec![Fault {
            kind: "fault",
            description: Some("NO CONTROL/POS DISAGREE".into()),
            code: Some("B1-006170".into()),
            ..Default::default()
        }]
    );
}

#[test]
fn mdc_block_fault_after_diagnostic_data() {
    let r = parse_mdc_continuation(
        "O DETERMINE MESSAGE\r\n       LRU NAME              DATA\r\n\
         \x20 350  CPC 1                100001\n\r\n\n\
         ATA31-30 CREW FORCE MEAS SYS       \r\n R AIL FDR CFS     MT238   30Nov2026  \r\n\
         \x20 FAILED/WIRING       07974  23:50\r",
    )
    .unwrap();
    assert_eq!(
        r.faults,
        vec![Fault {
            kind: "fault",
            ata_chapter: Some("31".into()),
            ata: Some("31-30".into()),
            system: Some("CREW FORCE MEAS SYS".into()),
            lru: Some("R AIL FDR CFS".into()),
            date: Some("30Nov2026".into()),
            status: Some("FAILED/WIRING".into()),
            time: Some("23:50".into()),
            ..Default::default()
        }]
    );
}

#[test]
fn mdc_block_cut_ata_line_keeps_system() {
    let r = parse_mdc_continuation(
        "1-61 TEMPERATURE CONTROL       \r\n LAVATORY FAN       B04    \r\n\
         \x20 FAILED/WIRING      \r\n  LOW FAN SPEED                     \r\n\
         Equation ID: B1-007306   \r\n\n        LRU DIAGNOSTIC DATA\r\n       LRU NAME           ",
    )
    .unwrap();
    assert_eq!(
        r.faults,
        vec![Fault {
            kind: "fault",
            system: Some("TEMPERATURE CONTROL".into()),
            lru: Some("LAVATORY FAN".into()),
            status: Some("FAILED/WIRING".into()),
            description: Some("LOW FAN SPEED".into()),
            code: Some("B1-007306".into()),
            ..Default::default()
        }]
    );
}

#[test]
fn mdc_block_only_diagnostic_data() {
    let r = parse_mdc_continuation(
        "#CFB             000000\r\n\n  271B  ACSC 1               000001\r\n\n\
         \x20 350A  ACSC 1               100000\r\n\n  350B  ACSC 1               100001\r\n\n\
         \x20 351A  ACSC 1               0E0000\r\n\n  351B  ACSC 1               000",
    )
    .unwrap();
    assert!(r.faults.is_empty() && r.parameters.is_empty());
}

#[test]
fn mdc_block_leaves_lookalikes_alone() {
    for text in [
        "#CFB2       NORM         NORM   \n\t 3       NORM         NORM   \n\t 4   NORM  NORM\n\t 5  NORM\n\t 6  NORM NORM\n\t 7  30NOV26 16:32:40\n\t 8   ",
        "L GEAR   DOWN\r\nR GEAR   DOWN\r\n",
        "PLS CALL OPS\r\nGATE 12 AT 1530\r\nTHANKS",
        "MACH             0804\r\nCAS              2730\r\nTAT              -210\r\nALT              35012\r\nGS FMC           4899\r\nINIT GW         291200\r\n",
    ] {
        assert!(parse_mdc_continuation(text).is_none(), "{text:?}");
    }
}

#[test]
fn boeing_b31b_climb_report() {
    let r = parse("B31BN1801U  306868 KBURKLASCL301126151801 7593040602982602987BCG3C-L200-0004  4630 -850220122690361").unwrap();
    assert_eq!(r.family, "boeing_ahm");
    assert_eq!(r.report, "B31B");
    assert_eq!(r.name.as_deref(), Some("ACMS B31B Climb"));
    assert_eq!(r.tail.as_deref(), Some("N1801U"));
    assert_eq!(r.flight.as_deref(), Some("868"));
    assert_eq!(r.departure.as_deref(), Some("KBUR"));
    assert_eq!(r.arrival.as_deref(), Some("KLAS"));
    assert_eq!(r.timestamp, utc_epoch(2026, 11, 30, 15, 18, 1));
    assert_eq!(r.software.as_deref(), Some("BCG3C-L200-0004"));
}

#[test]
fn boeing_b43c_tail_with_leading_space() {
    let r = parse(
        "B43C\r\n N8848Q 4382198KINDKAUSER011226015853\r\n 115 46360A79660B017BCG3C-L200-0004\r\n",
    )
    .unwrap();
    assert_eq!(r.tail.as_deref(), Some("N8848Q"));
    assert_eq!(r.flight.as_deref(), Some("2198"));
    assert_eq!(r.name.as_deref(), Some("ACMS B43C Cruise"));
    assert_eq!(r.timestamp, utc_epoch(2026, 12, 1, 1, 58, 53));
}

#[test]
fn boeing_a53a_cut_tail() {
    let r =
        parse("A53A\r\nC      3011201818533318\r\n21214MMSDCYVRESBSM22-H200-0004\r\n60B356\r\n")
            .unwrap();
    assert_eq!(r.tail, None);
    assert_eq!(r.flight.as_deref(), Some("2121"));
    assert_eq!(r.departure.as_deref(), Some("MMSD"));
    assert_eq!(r.arrival.as_deref(), Some("CYVR"));
    assert_eq!((r.day, r.month), (Some(30), Some(11)));
    assert_eq!(r.time.as_deref(), Some("20:18:00"));
    assert_eq!(r.phase.as_deref(), Some("ES"));
    assert_eq!(r.name.as_deref(), Some("ACMS A53A"));
    assert_eq!(r.software.as_deref(), Some("BSM22-H200-0004"));
}

#[test]
fn boeing_a86b() {
    let r = parse("A86BBSM25-H200-0003\r\nN37368 3011152626112253\r\n10942CLKORDKTPA60C25160C253\r\n60C-      \r\n").unwrap();
    assert_eq!(r.tail.as_deref(), Some("N37368"));
    assert_eq!(r.flight.as_deref(), Some("1094"));
    assert_eq!(r.departure.as_deref(), Some("KORD"));
    assert_eq!(r.arrival.as_deref(), Some("KTPA"));
    assert_eq!(r.time.as_deref(), Some("15:26:00"));
    assert_eq!(r.name.as_deref(), Some("ACMS A86B Climb"));
}

#[test]
fn cruise_reports() {
    let r = parse("CRZN69885KEWRKFLL011200013861-1975-470 34001077515768016421SCR24G3\r\n900863")
        .unwrap();
    assert_eq!(r.family, "cruise_report");
    assert_eq!(r.tail.as_deref(), Some("N69885"));
    assert_eq!(r.flight.as_deref(), Some("1642"));
    assert_eq!(r.departure.as_deref(), Some("KEWR"));
    assert_eq!((r.day, r.month), (Some(1), Some(12)));
    assert_eq!(r.time.as_deref(), Some("00:01:00"));
    let r =
        parse("CRZN928AN 880STL CLT 30111546 275 812 -128-413 3099307851394803198\r\n1SCR1AFA20")
            .unwrap();
    assert_eq!(r.tail.as_deref(), Some("N928AN"));
    assert_eq!(r.flight.as_deref(), Some("3198"));
    assert_eq!(r.departure.as_deref(), Some("STL"));
    assert_eq!(r.arrival.as_deref(), Some("CLT"));
    assert_eq!(r.time.as_deref(), Some("15:46:00"));
}

#[test]
fn sb01_snapshot() {
    let r = parse("SB016BA_ 23030-193  3112   30001\r\n030-193  3137   50001\r\nER001620  02  26 12-19237001837000M07\r\n").unwrap();
    assert_eq!(r.family, "acms_snapshot");
    assert_eq!(r.name.as_deref(), Some("ACMS SB01 Cruise"));
    assert_eq!(r.time.as_deref(), Some("00:16:20"));
    assert!(parse("SB0122BA_F-GZNT  LFPGKLAX 73\r\n 55218-0032221046").is_none());
}

#[test]
fn review_edge_cases() {
    let r =
        parse("A53A\rN77578 3011223636942492\r563 1KBOSKORDESBSM25-H200-0003\r60B558\r").unwrap();
    assert_eq!(r.flight.as_deref(), Some("563"));
    assert_eq!(r.time.as_deref(), Some("22:36:00"));
    let r = parse("CRZN69885KEWRKFLL311100013861-1975-470 34001077515768016421SCR24G3").unwrap();
    assert_eq!((r.day, r.month), (None, None));
    assert_eq!(r.phase, None);
    assert!(parse("CRZNABCDEKEWRKFLL011200013861").is_none());
    let r = parse("A380000282,1,1,TB000000;REP212,81;H0121281602200303.VH-OQG10011226013752020;H02YSSY WSSS          S0586S0785T900200101;H03;:").unwrap();
    assert_eq!(r.departure.as_deref(), Some("YSSY"));
    assert_eq!(r.flight, None);
    assert_eq!(r.software.as_deref(), Some("S0586S0785T900200101"));
    let r = parse("A380000282,1,1,TB000000;REP212,81;H0121281602200303.VH-OQG10011226013752020;H02YSSY WSSSUAE1234AB1S0586S0785T900200101;H03;:").unwrap();
    assert_eq!(r.flight.as_deref(), Some("UAE1234AB1"));
    assert_eq!(r.software.as_deref(), Some("S0586S0785T900200101"));
    let r = parse("A388000282,1,1,TB000000;REP212,81;H0121281602200303.VH-OQG10011226013752020;H02YSSY WSSS0000000000S0586S0785T900200101;H03;:").unwrap();
    assert_eq!(r.departure.as_deref(), Some("YSSY"));
    assert_eq!(r.flight, None);
}

#[test]
fn ei_command() {
    let r = parse_ei_command("EM07R0").unwrap();
    assert_eq!(r.family, "ei_command");
    assert_eq!(r.report, "EM07");
    assert!(parse_ei_command("HELLO").is_none());
}

#[test]
fn a380_reports() {
    let r = parse("A380000282,1,1,TB000000;REP212,81;H0121281602200303.VH-OQG10011226013752020;H02YSSY WSSSQFA81     S0586S0785T900200101;H03PARK BRAKE DEACTIVATED RIGHT BLG                                  ;:").unwrap();
    assert_eq!(r.family, "airbus_acms");
    assert_eq!(r.report, "REP212");
    assert_eq!(r.serial.as_deref(), Some("000282"));
    assert_eq!(r.aircraft_type.as_deref(), Some("A380"));
    assert_eq!(r.tail.as_deref(), Some("VH-OQG"));
    assert_eq!(r.timestamp, utc_epoch(2026, 12, 1, 1, 37, 52));
    assert_eq!(r.departure.as_deref(), Some("YSSY"));
    assert_eq!(r.arrival.as_deref(), Some("WSSS"));
    assert_eq!(r.flight.as_deref(), Some("QFA81"));
    assert_eq!(r.software.as_deref(), Some("S0586S0785T900200101"));
    assert_eq!(r.name.as_deref(), Some("PARK BRAKE DEACTIVATED RIGHT BLG"));

    let r = parse("A380000101,1,1,TB000000;REP212,80;H0121280602125844.9V-SKW10011226003134110;H02-------------------S0586S0785ACMSCDAM09;H03PARK BRAKE DEACTIVATED LEFT BLG ;:").unwrap();
    assert_eq!(r.tail.as_deref(), Some("9V-SKW"));
    assert_eq!(r.departure, None);
    assert_eq!(r.software.as_deref(), Some("S0586S0785ACMSCDAM09"));

    let r =
        parse("A380000831,1,1,TB000000;REP511,44;02P010346OMDB GMMNN25262E055355010414####P248")
            .unwrap();
    assert_eq!(r.departure.as_deref(), Some("OMDB"));
    assert_eq!(r.arrival.as_deref(), Some("GMMN"));
    assert_eq!(r.name.as_deref(), Some("Airbus ACMS Report 511"));

    let r = parse("A380000176,1,1,TBS32230;PRM;DS1,1,041514;PR17949.22422.68,4943.0664;:").unwrap();
    assert_eq!(r.name.as_deref(), Some("Airbus ACMS Parameters"));
}

const PFR_A321: &str = "MPF/               /AN.N562UW/FIAAL792D   /DM261207204900/DAKSEA/DSKPHL/WN26120722200027000006F/CTL\r,26120722210030310006ANTI ICE STBY PITOT\r,26120723020032000006L/G SHOCK ABSORBER FAULT\r,26120723020022000006AUTO FLT AP OFF\r,26120723020022000006AUTO FLT A/THR OFF\r,26120723390030310006ANTI ICE STBY PITOT\r/FR26120720490028460002FUEL LEVEL SENSINGFLSCU2 9QJ\r/IDFUEL\r/FR26120720500034530002NO ADF 1 DATA\r/IDCFDS\r/FR26120720590034120002ADIRU1(1FP1) IR BUS/WXR1(1SQ1)\r/IDRADAR 1\r/FR26120722200032310006CHECK LGCIU2 DISC INPUTS\r/IDEFCS 1\r,PHC 3\r,EFCS 2\r,AFS 1\r/FR26120722210032310006N LG EXTPROX SNSR(25GA)TGT POS\r/IDLGCIU 2\r,PHC 3\r,EFCS 2\r,AFS 1\r/FR26120723020032310006CHECK LGCIU1 DISC INPUTS\r/IDEFCS 1\r,EFCS 2\r,AFS 1\r/FR26120723020032210006N LG SHOCK ABSORBER(2526GM)\r/IDLGCIU 1\r/FR26120723020032210006N LG SHOCK ABSORBER(2526GM)\r/IDLGCIU 2\r ";

#[test]
fn post_flight_report() {
    let r = parse(PFR_A321).unwrap();
    assert_eq!(r.family, "airbus_pfr");
    assert_eq!(r.tail.as_deref(), Some("N562UW"));
    assert_eq!(r.flight.as_deref(), Some("AAL792D"));
    assert_eq!(r.departure.as_deref(), Some("KSEA"));
    assert_eq!(r.arrival.as_deref(), Some("KPHL"));
    assert_eq!(r.timestamp, utc_epoch(26, 12, 7, 20, 49, 0));
    assert_eq!(r.faults.len(), 14);
    let w = &r.faults[2];
    assert_eq!(w.kind, "warning");
    assert_eq!(w.description.as_deref(), Some("L/G SHOCK ABSORBER FAULT"));
    assert_eq!(w.ata.as_deref(), Some("32-00-00"));
    assert_eq!(w.flight_phase, Some(6));
    assert_eq!(w.timestamp, utc_epoch(26, 12, 7, 23, 2, 0));
    assert_eq!(
        r.faults[4].description.as_deref(),
        Some("AUTO FLT A/THR OFF")
    );
    let f = &r.faults[10];
    assert_eq!(f.kind, "failure");
    assert_eq!(
        f.description.as_deref(),
        Some("N LG EXTPROX SNSR(25GA)TGT POS")
    );
    assert_eq!(f.ata.as_deref(), Some("32-31-00"));
    assert_eq!(f.reported_by, ["LGCIU 2", "PHC 3", "EFCS 2", "AFS 1"]);
    assert_eq!(r.faults[6].flight_phase, Some(2));
    assert_eq!(
        r.faults[8].description.as_deref(),
        Some("ADIRU1(1FP1) IR BUS/WXR1(1SQ1)")
    );
}

#[test]
fn post_flight_report_comma_in_text() {
    let r = parse("MPF/               /AN.N182UW/FIAAL9794   /DM261207233600/DAKSEA/DSKPHL/WN26120801280077000006ENG 1 SHUT DOWN\r,26120801280028000006FUEL ENG 1 LP VALVE OPEN\r/FR26120801280076120006MASTER LEVER, HMU  ENG1B\r/IDEIU1FADEC\r/FR26120801300073250006CHECK ECB(59KD)/EIU CIRCUIT OR EIU2\r/IDEIU2FADEC\r  ").unwrap();
    assert_eq!(r.faults.len(), 4);
    assert_eq!(
        r.faults[2].description.as_deref(),
        Some("MASTER LEVER, HMU ENG1B")
    );
    assert_eq!(
        r.faults[3].description.as_deref(),
        Some("CHECK ECB(59KD)/EIU CIRCUIT OR EIU2")
    );
    assert_eq!(r.faults[3].ata.as_deref(), Some("73-25-00"));
    assert_eq!(r.faults[3].reported_by, ["EIU2FADEC"]);
}

#[test]
fn post_flight_report_first_block_only() {
    let head = "MPF/               /AN.N562UW/FIAAL792D   /DM261207204900/DAKSEA/DSKPHL/WN26120722200027000006F/CTL\r,26120722210030310006ANTI ICE STBY PITOT\r";
    let r = parse(&format!(
        "{head},26120723020032000006L/G SHOCK ABSORBER FAULT\r,261207230200220000"
    ))
    .unwrap();
    assert_eq!(r.faults.len(), 3);
    let r = parse(&head.replace("PITOT\r", "PI")).unwrap();
    assert_eq!(r.faults.len(), 1);
    assert_eq!(parse(&format!("#CFB{head}")).unwrap().faults.len(), 2);
}

#[test]
fn post_flight_report_line_endings() {
    let head = "MPF/               /AN.N562UW/FIAAL792D   /DM261207204900/DAKSEA/DSKPHL/WN26120722200027000006F/CTL";
    assert_eq!(parse(&format!("{head}\n")).unwrap().faults.len(), 1);
    let r = parse(&format!(
        "{head}\n,26120722210030310006ANTI ICE STBY PITOT\n"
    ))
    .unwrap();
    assert_eq!(r.faults.len(), 2);
    assert_eq!(r.faults[0].code, None);
    let r = parse(&format!("{head}\r\n,261207230200220000")).unwrap();
    assert_eq!(r.faults.len(), 1);
    let lf = PFR_A321.replace('\r', "\n");
    let r = parse(&format!("{}\n,261207230200220000", lf.trim_end())).unwrap();
    assert_eq!(r.faults.len(), 14);
    assert_eq!(r.faults[13].reported_by, ["LGCIU 2"]);
}

/// Pieces the mutations splice in: separators, digits and letters the layouts read, and wide
/// characters (`\w` marks, Unicode digits and whitespace, the Kelvin sign and long s that
/// case folding reaches) where the classes of the patterns xng reads with differ.
const PIECES: [&str; 58] = [
    " ", "  ", "\t", "\r", "\n", "\r\n", "\n\r", "\u{a0}", "\u{2003}", "0", "1", "5", "9", "00",
    "A", "C", "N", "Z", "R", "L", "I", "O", "AB", "-", ".", ",", "/", ":", "#", "<", ">", "_", "%",
    "(", ")", "=", "&", "é", "\u{301}", "²", "\u{663}", "\u{FF11}", "\u{966}", "\u{212A}",
    "\u{17F}", "k", "s", "a", "DOOR ", "REP", " ER", "SCR", "ATA", "LEG:", "C1 ", "//", "\u{203F}",
    "    ",
];

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }

    /// A character position of `s`, its end included.
    fn position(&mut self, s: &str) -> usize {
        let ends: Vec<usize> = s.char_indices().map(|(i, _)| i).chain([s.len()]).collect();
        ends[self.below(ends.len())]
    }
}

/// The byte `n` characters after `from`, or the end.
fn advance(s: &str, from: usize, n: usize) -> usize {
    s[from..]
        .char_indices()
        .nth(n)
        .map_or(s.len(), |(i, _)| from + i)
}

/// `text` with one to three random edits: a piece put in or written over, a range dropped or
/// repeated, or the text cut.
fn mutate(text: &str, rng: &mut Rng) -> String {
    let mut s = text.to_string();
    for _ in 0..=rng.below(3) {
        let (a, b) = (rng.position(&s), rng.position(&s));
        let (from, to) = (a.min(b), a.max(b));
        let piece = PIECES[rng.below(PIECES.len())];
        match rng.below(6) {
            0 => s.insert_str(a, piece),
            1 => {
                let end = s[a..].chars().next().map_or(a, |c| a + c.len_utf8());
                s.replace_range(a..end, piece);
            }
            2 => {
                let end = s[a..].chars().next().map_or(a, |c| a + c.len_utf8());
                s.replace_range(a..end, "");
            }
            3 => s.replace_range(from..advance(&s, from, 8).min(to), ""),
            4 => {
                let end = advance(&s, from, 12).min(to);
                let copy = s[from..end].to_string();
                s.insert_str(end, &copy);
            }
            _ => s.truncate(a),
        }
    }
    s
}

fn seed_texts() -> Vec<String> {
    let round6: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/maintenance-round6-fixtures.json")).unwrap();
    let samples: Vec<String> =
        serde_json::from_str(include_str!("../fixtures/report-samples.json")).unwrap();
    round6["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["text"].as_str().unwrap().to_string())
        .chain(samples)
        .chain(SEEDS.iter().map(|s| (*s).to_string()))
        .collect()
}

fn json<T: serde::Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).unwrap()
}

/// Ours against xng's on one text; a text xng panics on is ours alone, which must not panic.
fn assert_reads_like_xng(text: &str) {
    let ours = (
        json(&parse(text)),
        json(&parse_mdc_continuation(text)),
        json(&parse_ei_command(text)),
        parse_airbus_tables(&lines(text))
            .into_iter()
            .map(|c| (c.table, c.row, c.name, c.value))
            .collect::<Vec<_>>(),
    );
    let Ok(theirs) = std::panic::catch_unwind(|| {
        (
            json(&xng_acars::maintenance::parse(text)),
            json(&xng_acars::maintenance::parse_mdc_continuation(text)),
            json(&xng_acars::maintenance::parse_ei_command(text)),
            xng_acars::maintenance::parse_airbus_tables(&lines(text))
                .into_iter()
                .map(|c| (c.table, c.row, c.name, c.value))
                .collect::<Vec<_>>(),
        )
    }) else {
        return;
    };
    assert_eq!(ours, theirs, "{text:?}");
}

/// Every layout's text, mutated where its patterns branch, reads as xng reads it.
#[test]
fn mutated_reports_read_like_xng() {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    for seed in seed_texts() {
        assert_reads_like_xng(&seed);
        for _ in 0..MUTATIONS {
            assert_reads_like_xng(&mutate(&seed, &mut rng));
        }
    }
}

const MUTATIONS: usize = 200;

/// Bodies of `- #EI` uplinks, read on their own.
const SEEDS: [&str; 4] = ["EM07R0", "EM26A1", "EM10S  ", "AB12C9\r\n"];

/// Inputs at the edges of the patterns xng reads with: Unicode case folding, digits, spaces
/// and word characters, and the backtracking the hand-written readers replay.
#[test]
fn pattern_edges_read_like_xng() {
    let table = "A320,012329,1,1,TB000000/REP230,00,00,1/\r\n          APU USAGE REPORT <230>\r\n\r\n\
        C1 VH-X3H NOV30 22.37.28 YSSY YBBN 0812\r\n\r\nC3 APU BURN   APU USAGE\r\n      87 UNIT 51 min\r\n\r\n";
    for unit in [
        "kg",
        "\u{212A}G",
        "\u{17F}EC",
        "LBS",
        "lB",
        "Hrs",
        "%",
        "Psi",
        "dEg",
        "kgs",
        "\u{131}",
        "K",
    ] {
        assert_reads_like_xng(&table.replace("UNIT", unit));
    }
    let pfr = "MPF/               /AN.N562UW/FIAAL792D   /DMSTAMP/DAKSEA/DSKPHL/WNRECORD\
        0006F/CTL\r\n,26120722210030310006ANTI ICE STBY PITOT\r\n";
    for (stamp, record) in [
        ("\u{662}\u{666}1207204900", "26120722200027000"),
        ("261207204900", "\u{662}\u{666}120722200027000"),
        ("261207204900", "2612072220  27000"),
        ("\u{FF12}61207204900", "261207222000\u{FF12}7000"),
    ] {
        assert_reads_like_xng(&pfr.replace("STAMP", stamp).replace("RECORD", record));
    }
    let params = "AB  12  34\r\nL N1  82.1 %  x\r\nR ITT   720 C/S  \r\n\
        LA FLEX DELTA 4    12\r\n\u{a0}RA N2   99.5   %\r\nL (OIL) P=2,3   -4.5   PSI\r\n";
    for text in [format!("PAGE 00002\r\n{params}"), params.to_string()] {
        assert_reads_like_xng(&text);
    }
    for tail in ["1234I", "123AO", "12AB", "12IO", "1234A", "0234A"] {
        assert_reads_like_xng(&format!("CRZN{tail}KEWRKFLL011200013861-1975 0123SCR\r\n"));
    }
    let doors = "<REP512B PRECESION PILOT REPORT - DOORS PAGE>\r\nDATE:08-12-26\r\n\
        L1 DOOR OPEN   :08,05:12:30 ..,..:..:..\r\nNAMEDOOR CLOSED :08,05:40:02\r\n";
    for name in [
        "FWD ",
        "\u{301}FWD ",
        "²FWD ",
        "_L1 ",
        "-L1 ",
        "ABCDEF ",
        "R9 ",
    ] {
        assert_reads_like_xng(&doors.replace("NAME", name));
    }
    for apm in [
        "APM  12X  N1 UAL1 KIADKLAX011226070620,737789,",
        "APM  12  N1 UAL1 KIADKLAX011226070620,737789,",
        "B03A \r\n \nAPM N1 UAL1 KIADKLAX011226070620,737789,",
        "B03A\r\r\nAPM 1 N1 UAL1 KIADKLAX011226070620,",
    ] {
        assert_reads_like_xng(apm);
    }
    for breaks in ["\r", "\n\n", "\r\r\n", "\n\r\n\r", "\n\n\n", "\r\n\r\n\r"] {
        assert_reads_like_xng(&format!(
            "001014800301010734166{breaks}R01/A33001,1,1\r\nC1,F-UJCS ,26NOV30,15.34.24,EHEH,EHEH,FAF4135   ,7000,379\r\n"
        ));
    }
    for start in ["\r", "\r\n", "\n", ""] {
        assert_reads_like_xng(&format!(
            "B43C{start} N8848Q 4382198KINDKAUSER011226015853\r\n 115 46360A79660B017BCG3C-L200-0004\r\n"
        ));
    }
}
