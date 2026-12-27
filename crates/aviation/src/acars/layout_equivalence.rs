//! The hand-written OOOI, position, short-label and Q-series readers against xng's regular
//! expressions: on samples, on every cut of them and on every one-character change.

use serde::Serialize;
use serde_json::Value;

use super::{oooi, position, qseries, short_ops};

const LABELS: &[&str] = &[
    "10", "11", "12", "13", "14", "15", "16", "17", "18", "1M", "20", "21", "22", "23", "24", "27",
    "28", "2D", "2F", "30", "31", "32", "33", "36", "38", "39", "3A", "3L", "40", "41", "44", "49",
    "4J", "4R", "4T", "52", "5Z", "80", "81", "82", "83", "8B", "8D", "C1", "H1", "Q1", "Q2", "QC",
    "QD", "QE", "QF", "QP", "QQ", "QR", "QS", "RA",
];

/// Characters each layout reads differently: separators, line ends, ASCII and other
/// digits, a combining mark (a `\w` but not alphanumeric), a superscript (the reverse) and
/// Unicode spaces.
const EDITS: &[char] = &[
    ' ', '\n', '\r', '\t', '0', '5', 'A', 'N', '-', '/', ',', ':', '*', '\u{663}', '\u{301}',
    '\u{b2}', '_', '\u{85}', '\u{a0}',
];

const SAMPLES: &[(&str, &str)] = &[
    ("QF", "KEWR2210KATL"),
    ("QF", "EWR2210ATL"),
    ("QQ", "KEWRKSWF20041942"),
    ("QQ", "KEWRKDFW1829OS KDFW /FUL0306/MO 1816/APH 0000000"),
    ("Q2", "KSFO0830"),
    ("QP", "KLAXKJFK1305"),
    ("QS", "KLAXKJFK2247"),
    ("H1", "#DFB engine data"),
    ("SA", "0EV121314V"),
    ("QF", "??"),
    ("Q0", ""),
    (
        "80",
        "1101 OFFRP  0001/21 KDCA/KSEA .N535AS\r\n/OUT 1258/OFF 1318/FOB 0391/ETA 1822/CAB 1254",
    ),
    (
        "80",
        "3501 SUMMRY 3390/20 KPHX/KILN .N337AZ\r\n/OUT 1600/FOB 0541\r\n/OFF 1615/FOB ----\r\n/ON  1930/FOB ----\r\n/IN  1937/FOB 0224",
    ),
    (
        "80",
        "1001 OUTRP 1925/21 KBOS/MMGL .XA-VSX/OUT 1245/FOB  171",
    ),
    (
        "30",
        " /FB 0069/AD ----/N 42.372,W 71.028,1001 OUTRP  0940/22 KBOS/---- .N2086J\r\n/OUT 0348/FOB 0069",
    ),
    (
        "31",
        " /FB 0242/AD TJSJ/N 28.420,W 81.307,1101 OFFRP  2133/22 KMCO/TJSJ .N506JB\r\n/OUT 0328/OFF 0349/FOB 0242/ETA 0618",
    ),
    (
        "32",
        "/FB 0131/AD KBOS/N4222.1,W07100.2,1201 ONRP   0150/22 KSAV/KBOS .N3189J\r\n/ON  0328/FOB 0131",
    ),
    (
        "33",
        " /FB 0080/AD KBOS/N 42.371,W 71.006,1301 INRP   2166/21 KRSW/KBOS .N558JB\r\n/ON  1547/IN  1552/FOB 0080",
    ),
    (
        "8D",
        "13H3 INRP   2513/21 EKCH/EGPH .OY-KBR\r\n/ON 1825/IN 1828",
    ),
    (
        "82",
        "1001 OUTRP  0602/21 YSSY/RKSI .HL7626\r\n/OUT 2347/FOB 3084",
    ),
    (
        "80",
        "3N01 POSRPT 0581/27 KIAD/MSLP .N962AV\r\n/POS N38541W077244",
    ),
    ("11", "OUT01    ETH309/22220151HKJKHAAB\r\n0151 16510600"),
    ("12", "OFF01    CSN654/21212021EGKKZHCC\r\n2021 5490936  98"),
    ("13", "ONN01   WJA2251/21220021MMPRCYYC\r\n00210167"),
    ("14", "INN01UAE179    /21211019OMDBEPWA\r\n1017 1761011"),
    ("13", "ONN011317EGJB"),
    ("11", "OUT0105400525LSZHEGLL"),
    ("12", "OFF010247DIA02KEWREGLL0859BAB7080926130450READY "),
    ("14", "INN010611EGLL 484 480  56  54"),
    ("14", "INN011053----"),
    ("16", "MVT01063100EGLLELLX000048000048021"),
    ("10", "OUT04A21204409KSFO2044RJTT"),
    ("10", "ONN04A21200226YSSY2002"),
    ("10", "M34AJL0111OUT04A22003718RJTT0037RJOO"),
    ("11", "OFF01A21070436RJSSRJCC070421"),
    (
        "14",
        "M99ANH0218INN01ANA218    /21212126EDDMRJTT\n\t2124192 ",
    ),
    ("10", "ETA04M22062329   VTBS090161  340Y"),
    (
        "13",
        "210513 KLAX KATL6\r\n07830550038005490542            ",
    ),
    (
        "10",
        "210610 KLAX KATL6\r\n07830603037905520549054205500550            ",
    ),
    (
        "10",
        "212010 KORD KATL6\r\n2894200502051942        19411941000000000000",
    ),
    (
        "15",
        "210015 KSAT KBOS6\r\n081600450059\r\n000000903094901036000000000000001160000148",
    ),
    (
        "15",
        "M70ADL0065201915 KLAX NZAA6\n\t006519470293\n\t      391944456540488833007827   ",
    ),
    ("14", "210014 KSAT KBOS6\r\n0816005600560059"),
    ("14", "212214 KJFK KSFO6\r\n03632222        "),
    (
        "11",
        "210111 KSAT KBOS6\r\n081600560056111390  0       0011600001490045\r\n\r\n",
    ),
    (
        "11",
        "210511 KSLC KBOS8\r\n07020454    111200  0                   0449\r\n",
    ),
    ("13", "210514 KDTW KLAX6\r\n0694062900810084"),
    (
        "12",
        "212212 KSFO KATL6\r\n2253\r\nLONG LINE OF DEPARTURES\r\n",
    ),
    (
        "17",
        "210617 KDTW EDDF7\r\n/FN 0086\r\nAGPED   06103900727-602750290039682",
    ),
    (
        "11",
        "OUT,V02,CX 837 20261121 1,CYVR,VHHH,2044,2036,----, 1179",
    ),
    ("13", "ONE,V02,CX 105 20261122 1,VHHH,YMML,0124,   96"),
    (
        "RA",
        "SOULS: 69\r\nCARGO:  1280 ZFW: 64946\r\n\r\n OUT: 0353    OFF: 0409\r\n  IN: 0601     ON: 0551\r\nDOOR: 0603\r\n",
    ),
    ("4T", "PSHBK AC0281/21/22 YVR 0603Z/    Z/    Z/0605Z"),
    ("4T", "ETA AC0404/21/21 YUL 1510Z"),
    ("4T", "ATD AC0128/22/22 YVR 0740Z"),
    ("4T", "ARV AC0856/21/22 LHR 0823Z"),
    ("4T", "EAA AC7267/21/22 YYZ 0908Z"),
    (
        "4T",
        "AGFSR AC0842/21/22/YYZFRA/0853Z/839/5146.5N00231.5W/389/CRUISE/0137/0342/M54/277016/0261/112/500/0242/0257/****/****",
    ),
    (
        "4T",
        "AGFSR AC0856/21/22/YYZLHR/0823Z/733/5128.7N00028.0W/000/RL OUT/0118/0527/P08/085005/0111/090/106/0127/0150/0823/----",
    ),
    (
        "4T",
        "AGFSR AC0328/22/22/YYCYUL/0826Z/144/5057.2N11149.2W/270/LEVEL /0105/0012/M44/349019/0289/097/27 /0741/0810/    /    ",
    ),
    (
        "4T",
        "AGFSR AC2359/21/22/LAXYVR/0447Z/103/4912.1N12310.8W/262/TAXI/I/0033/0051/P4 /100004/0054/100/49 /0206/0223/0447/    ",
    ),
    (
        "4T",
        "AGFSR AC0842/21/22/YYZFRA/0853Z/839/5146.5N00231.5W/389/CRUISE/0137/0342/0242/0257/****/****",
    ),
    (
        "12",
        "OFF,V02,CX 837 20261121 1,CYVR,VHHH,2044,2104,1004, 1175",
    ),
    (
        "12",
        "OFF,V03,CX 83  20261121 2,KLAX,VHHH,0437,0500,CX,1711",
    ),
    ("12", "OFF,V01,CX 314220261121 1,VIDP,VHHH,1008,1029,,  473"),
    (
        "12",
        "OFF,V02,CX 837 20261121 1,CYVR,VHHH,2044,----,----, 1175",
    ),
    (
        "16",
        "CAR,V03,CX 181 20261122 1,CX0181,22NOV26,VHHH,YSSY,01,Y\r\n1655,1721,0151,0157,1655,0829,---,--------,--------, ",
    ),
    ("11", "OUT0118321827LSZH.FOB19560"),
    ("12", "OFF010652LSZHLEMD"),
    ("14", "INN010817EGLL.FOB6920"),
    (
        "10",
        ":PAD11\r\nUTC\r\nARRIVAL- GZBJI BA130  \r\nSTAND 563  ATA 0847 //\r\n\r\n\r\nA350/A380/B777/B787 LHR ARRIVALS ONLY.",
    ),
    (
        "10",
        ":PAD11\r\nUTC\r\nARRIVAL- GNEOZ BA1440 \r\nATA 0851 //\r\n\r\n*** HEATHROW EARLY ARRIVALS ***",
    ),
    (
        "10",
        "4PAD11/SLOT\n\tIB154 ECOOL\n\tSTD 0335 STA 1310\n\tATD 0357\n\tDLY 0022 93 0015 89 0007\n\t",
    ),
    (
        "13",
        "  0313          6\r\n    033200740328    173165061208",
    ),
    (
        "13",
        "  0113 ---- ----6\r\n000001550198--------            ",
    ),
    (
        "10",
        "  0110 ---- ----6\r\n0000----0196------------01550155            ",
    ),
    (
        "10",
        "  1410          6\r\n    14440344----            1444083617028547",
    ),
    (
        "11",
        "  2311          6\r\n    23290109003163                      2322\r\n\r\n",
    ),
    ("14", "  2314          6\r\n    23290109    "),
    ("4T", "ETA AC0842/21/22 FRA 1010Z"),
    ("4T", "EAA AC0856/21/22 LHR 0831Z"),
    ("4T", "EAA AC0856/21/22 LHR 2531Z"),
    ("31", "ETA,V01,CX 111 20261121 1,VHHH,YSSY,2009,  144"),
    (
        "11",
        ":PAD11\r\nUTC\r\nARRIVAL- GXWBB BA066  \r\nSTAND 305  ETA 0658 //\r\nON STAND- UNKNOWN //",
    ),
    (
        "10",
        ":PAD11\r\nUTC\r\nARRIVAL- GXWBB BA066  \r\nETA 0658 //",
    ),
    ("13", "992513 KLAX KATL6\r\n07830550038005490542"),
    ("13", "219913 KLAX KATL6\r\n07830550038005490542"),
    ("10", "OUT04A99204409KSFO2044RJTT"),
    ("13", "INC,V02,CX 140 20261122 1,YPPH,VHHH,1556"),
    ("13", "ONA,V02,CX 105 20261122 1,VHHH,YMML,0124"),
    ("4T", "PSHBK AC0281/99/00 YVR 0000Z/    Z/    Z/0605Z"),
    ("11", "OUT01ETH309/22220151HKJKHAAé0151"),
    (
        "49",
        "01OFF     APZ136/211728KIADRKSI\r\n+  383182.8+ 21.1215102230851",
    ),
    (
        "49",
        "01IN      UAL770/050912LEBLKORD\r\n+  0     0.0+ 12.0",
    ),
    ("49", "01ERDCUAL770    /042300LEBLKORD\r\n+31994297.4- 11.1"),
    ("49", "01OUT **********/**************\r\n*****"),
    ("49", "01OUT     APZ136/002359KIADRKSI\r\n+"),
    ("49", "01OFF     APZ136/212400KIADRKSI\r\n+"),
    ("22", "OFF01YX5763/21212240KDCAKLGA224047  77"),
    ("22", "OFF02\r\nKOAK,KLAS,1839,17.2"),
    ("44", "OFF02,N35575W115081,KHND,KPSP,1121,0458,0530,016.8"),
    ("44", "/FB 0083/AD KRDU/N3823.5,W07507.3,INA03,KRDU,2337"),
    (
        "QE",
        "-------------------OUT REPORT\r\nDEP RCKU,OUT 1118,FOB 106",
    ),
    (
        "QE",
        "M77ASC4873-------------------OUT REPORT,DEP ZSQD,OUT 2350,FOB 110",
    ),
    (
        "QF",
        "----------OFF REPORT\r\nDEP RCKU,OFF 1124,DES RCSS,FOB 106",
    ),
    ("QC", "-------ON REPORT\r\nDES RCKU,ON 0843,FOB 111"),
    (
        "QD",
        "M55AZH9110------------INNRPT\n\tDES ZGSZ,N 22380E113495,IN 165807,FOB ,DEP ZBAA",
    ),
    ("QE", "MEL2019       60WSI"),
    ("QE", "---1116       29---"),
    ("QF", "PHL1412GSOOS GSO/FUL0628"),
    ("QC", "IAD2128"),
    ("QD", "SFO164100792"),
    ("QC", "KIAD2128"),
    ("QP", "KSEAKORD    0276     "),
    (
        "14",
        "/14 OFF EVENT      / KIAD KMCO 21 145718/TIME 1457\r\n/AU 17542332",
    ),
    (
        "17",
        "/17 POST RPT       / KORD KAUS 21 214146/TIME 2140\r\n/FOB 0068",
    ),
    (
        "18",
        "/18 POST TIMES SECS/ KSFO KDFW 20 042934/IN TIME0428/PDOOR 042934",
    ),
    (
        "18",
        "/18 FLT TIMES SECS / DGAA KIAD 20 094735\r\n/M11 PDOOR TIME 220923\r\n/M13 OUT TIME 221610\r\n/M14 OFF TIME 223552\r\n/M15 ON TIME 093824\r\n/M16 IN TIME 094635\r\n/M17 POS",
    ),
    ("12", "/12 CREW EVENT     / KMSP KORD 21 222646/TIME 2226"),
    (
        "80",
        "3001 DEPDLY 0187/22 KORD/MMMX .XA-VXZ\r\nATD 0713/ETD 0705/ETO 0733/FOB 13297\r\n35A/0008",
    ),
    (
        "80",
        "3N01 POSRPT 0381/22 KCVG/EDDP .D-AJFK\r\n/POS N42527W081184/ALT +35001/MCH 0807/FOB 0524",
    ),
    (
        "80",
        "3A01 OPSCTL 3163/02 KRFD/KMHT .N1013A\r\nOUT 0450 OFF0505 \r\nETA0654",
    ),
    (
        "1M",
        "/AY0531/ETA01/221126/EFHK/EFRO/EFOU/2JK0\r\n0626/EFRO03/   ",
    ),
    ("10", "ETA31A22055150KLC1708 ELLXEHAM220602EHAM  30"),
    ("8B", "V09CA032/OFFRP/ESSA/EKCH/22/0505/ETA0602/"),
    (
        "40",
        "FPR\r\n. FLT 1407 PHX-DFW SKD ARR 2355L\r\n                 A PLUS 14 0009L\r\n                   PLN     0051L\r\n  OUT  0421             0219  TOT / CTR\r\n  OFF  0434             0215      /\r\nWETAL  0439     123/    0197      /",
    ),
    (
        "C1",
        ".TULYVAA 220558\n\tAGM\n\tAN N786AN/FI AA0996\n\t-   FPR\n\t. FLT 996  EZE-DFW SKD ARR 0630L\n\t                 A PLUS 14 0644L\n\t                   PLN     1028L\n\t  OUT  0538             1904  TOT / CTR\n\t  OFF  0554             1890      /\n\tR212J  0559     096/    1827      /",
    ),
    (
        "C1",
        ".NDCULUA 220440\r\nAGM\r\nAN N496UA\r\n-  FLT# 2464-21    KSFO     04:40\r\nPART 117        RLS 1   ACT DEP 0439\r\nCCO TIME(ZULU)\r\n",
    ),
    (
        "C1",
        ".NDCULUA 220506\r\nAGM\r\nAN N76523\r\n-  FLT# 2056-21   KLAX      05:06\r\nPART 117        RLS 3  EST DEP 0535\r\n",
    ),
    (
        "20",
        "POSN38160W077075,,211733,360,OTT,212041,,N42,19689,40,544",
    ),
    ("20", "POS N38160W077075,,211733,360,OTT"),
    ("20", "POSN32249E045047,,082806,380,DEBNI"),
    (
        "H1",
        "POSN43312W123174,EASON,215754,370,EBINY,220601,ELENN,M48,02216,185/TS215754,0921227A40",
    ),
    (
        "H1",
        "POSN45209W122550,PEGTY,220309,134,MINNE,220424,HISKU,M6,060013,269,366,355K,292K,730A5B",
    ),
    (
        "4J",
        "POS/ID91459S,BANKR31,/DC03032024,142813/MR64,0/ET31539/PSN39277W077359,142800,240,N39300W077110,031430,N38560W077150,M28,27619,MT370/CG311,160,350/FB732/VR329071",
    ),
    (
        "4J",
        "4J01 POSWX 0318/20 ETAD/ETAD .00318S\n/POS N5043.5E01121.8/OVR 0817",
    ),
    (
        "22",
        "N 394138W 752038,-------,140706,11549, ,      , ,M  1,31175  14,  79,",
    ),
    (
        "22",
        "S 335612E1511038,-------,140706,11549, ,      , ,M  1,31175  14,  79,",
    ),
    (
        "22",
        "N 396038W 752038,-------,140706,11549, ,      , ,M  1,31175  14,  79,",
    ),
    ("22", "N 394138W 752038,-------,140706"),
    (
        "15",
        "FST01LSGGEGLLN51156E0002939129  22  22     25245      312  15541535",
    ),
    (
        "15",
        "FST01EGLLKDFWN360723W0941883380 126 637 M54C072066194187450  00560011",
    ),
    ("15", "FST01EGLLKJFKN951560W0002939129"),
    ("15", "REQPOS"),
    (
        "5Z",
        "OS PHNL /POS053128,N021026,W157425, 10041,452,309, 11 ,168120,127,013,0114",
    ),
    ("5Z", "OS KDFW /IR KDFW0653"),
    ("5Z", "OS KBDL /POS043329,N037785,W077219, 36985"),
    ("3L", "S 33.984/E151.553 /UTC 0004"),
    ("3L", "S 93.984/E151.553 /UTC 0004"),
    (
        "32",
        "APR,V04,CX 105 20261201 1,0-37.841,+144.784,038,009500",
    ),
    (
        "32",
        "APR,V03,CX 327320261130 1,KMIA,PANC,N050.028,W113.507,34001, 545",
    ),
    ("32", "APR,V09,CX 105 20261201 1,0-37.841,+144.784"),
    (
        "36",
        "28,E,01DEC26,010824,N 36.589,W 78.066,36030, 12320,KMCO,KLGA,KLGA,31/,/",
    ),
    (
        "36",
        "28,E,01DEC26,003330,N3826.2,W07632.5,36997,8000,KTPA,KBOS,KBOS,27/,/",
    ),
    (
        "16",
        "POS02    ASA101/30010013EGLLKSEA\r\nN47442W122183,5372,001300,+176,-145,36,195,0019,-536,207,0.348,+3,24.0",
    ),
    ("12", "ETR01G74403/30010000KCAEKORD0043N39561W085244714"),
    ("12", "ETR01G74403/30010000KCAEKORD0043N39961W085244714"),
    ("20", "RST something"),
    ("4J", "no position here"),
    ("24", "070539 KATL EDDF8 /FN 0028"),
    ("4J", "08054J KLGA KDSM7 /FN 4410 SOMETHING ELSE"),
    ("52", "2612083055931"),
    ("49", "01OFF     APZ136/211728KIADRKSI\r\n+  383182.8+ 21.1"),
    ("49", "01IN      APZ136/21172****KIAD"),
    ("22", "OFF02\r\nKOAK,KLAS,1839,17.2"),
    ("44", "OFF02,N35575W115081,KHND,KPSP,1121,0458,0530,016.8"),
    (
        "QE",
        "-------------------OUT REPORT\r\nDEP RCKU,OUT 1118,FOB 106",
    ),
    (
        "16",
        "CAR,V03,CX 181 20261122 1,CX0181,22NOV26,VHHH,YSSY,01,Y\r\n1655,1721,0151,0157,",
    ),
    (
        "C1",
        "OUT: 0538    OFF: 0551\r\n  IN: 0712     ON: 0649\r\nDOOR: 0713",
    ),
    ("RA", "X OUT:0538 OFF:----\n IN: 0712 ON: 0649"),
    ("4T", "PSHBK AC0281/21/22 YVR 0603Z/    Z/    Z/0605Z"),
    ("4T", "ATD AC0128/22/22 YVR 0740Z"),
    ("4T", "ARV AC0856/21/22 LHR 0823Z \r\n"),
    (
        "4T",
        "AGFSR AC0856/21/22/YYZLHR/0823Z/733/5128.7N00028.0W/000/370/0480/M56/27045/0090/EGLL/TAXI/I/0127/0150/0823/----",
    ),
    (
        "10",
        ":PAD11\r\nUTC\r\nARRIVAL- GZBJI BA130  \r\nSTAND 563  ATA 0847 //",
    ),
    (
        "11",
        ":PAD11\r\nUTC\r\nARRIVAL- GXWBB BA066  \r\nSTAND 305  ETA 0658 //",
    ),
    ("10", ":PAD11\nUTC\nARRIVAL- GZBJI BA130\nATA 0847 //"),
    (
        "10",
        "4PAD11/SLOT\n\tIB154 ECOOL\n\tSTD 0335 STA 1310\n\tATD 0357",
    ),
    ("4T", "ETA AC0842/21/22 FRA 1010Z"),
    ("4T", "EAA AC0856/21/22 LHR 0831Z"),
    ("31", "ETA,V01,CX 111 20261121 1,VHHH,YSSY,2009,  144"),
    (
        "80",
        "3N01 POSRPT UAE709    /22 OMDB/FIMP .A6-EXO\r\nPOS .../TAS 506/ETA 0959",
    ),
    (
        "80",
        "3N01 POSRPT/1665/ORGDATE0437/15 LTAJ/EDDL .TC-CPD\r\n/POS -----/N49368/-/ETA0551",
    ),
    (
        "80",
        "3N01 POSRPT 0054/SKBO/LFPG .N786AV/03A04:38\r\n.../ETA 0510",
    ),
    ("80", "3N01 POSRPT 0054/1234/LFPG\r\n/ETA 0510"),
    (
        "83",
        "3401 ETA    0317/22 LFPG/LIRF .EI-DTN\r\n/ETA 0650/FOB 0058",
    ),
    (
        "28",
        "3702 INRANG 2223/22 KSEA/KPDX  N622QX /ETA 0515/EFD 063",
    ),
    (
        "80",
        "3001 DEPDLY 0187/22 KORD/MMMX .XA-VXZ\r\nATD 0713/ETD 0705/",
    ),
    (
        "80",
        "X,3001 DEPDLY 0187/22 KORD/MMMX .XA-VXZ\r\nX\nATD 0713/ETD 0705",
    ),
    ("33", "ETA RPT\r\nETA 0912"),
    ("80", "ETARPT\r\nETA 0845"),
    ("83", "V09CA033/ETA-30/0550/"),
    ("8B", "V09CA032/OFFRP/ESSA/EKCH/22/0505/ETA0602/"),
    ("8B", "V09CA032/OFFRP/ESSA/EKCH/22/0505/"),
    ("10", "ETA31A22055150KLC1708 ELLXEHAM220602EHAM  30"),
    (
        "14",
        "PRESENT POSITION REPORT\r\nDMY 211126,UTC 052937,LAT N41.561,ETA 0559,FOB 15135,ETA 0600",
    ),
    ("3A", "/ETA 0905/LAT N 49.194/LON E 14.547/ALT 29999/FB 70"),
    (
        "1M",
        "/AY0531/ETA01/221126/EFHK/EFRO/EFOU/2JK0\r\n0626/EFRO03/",
    ),
    (
        "81",
        "TRAKK 0627 FL370 FOB18.3\r\nAVERE 0645/HAR 0702\r\nETA 0754 EFOB 12.3",
    ),
    (
        "40",
        "FPR\r\n. FLT 1407 PHX-DFW SKD ARR 2355L\r\n. X\r\n  OUT  0421 X\r\n  OFF  0434 X\r\n",
    ),
    (
        "C1",
        "AGM\r\n- FPR\r\n\t. FLT 1407 PHX-DFW SKD ARR 2355L\r\n\t  OUT  0421 \r\n\t  ON  0434 ",
    ),
    (
        "C1",
        "X\n-  FLT# 2464-21    KSFO     04:40\r\nPART 117        RLS 1   ACT DEP 0439",
    ),
    (
        "16",
        "OFF,V02,CX 837 20261121 1,CYVR,VHHH,2044,2104,1004, 1175",
    ),
    ("11", "ONE,V02,CX 105 20261122 1,VHHH,YMML,0124,   96"),
    ("11", "OFF,V02,CX 837,CYVR,VHHH,2044,2104"),
    ("24", "070539 KATL EDDF8 /FN 0028"),
    ("24", "070524 KATL EDDF8 /FN 0028 X"),
    ("4J", "08054J KLGA KDSM7 /FN 4410 /L1 DOOR OPEN 055912"),
    ("4J", "08054J KLGA KDSM7 /FN 4410 0412PO055611 PAX LEFT"),
    ("4J", " 8054J 7 PC055611 AFT CARGO   X Y"),
    ("4T", "08054T KLGA KDSM7 /FN 4410  IN TIME :055912 X"),
    ("30", "08 530 KLGA KDSM7 HELLO"),
    ("39", "080539 KLGA KDSM7 /FN 12345 X"),
    ("23", "INN01YX4410/08080559KLGAKDSM055912 61"),
    ("13", "ONN020245/08080554NZQNYSSY 055431 X"),
    ("11", "INN01A080557120561RJCC0554 X"),
    ("10", "ETA53A08055901KLM82C LKPREHAM080648EHAM 35"),
    ("20", "RST31A08055901KLM82C LKPREHAM"),
    ("11", "/AY1173/OFF01/081226/EFHK/EPKK//2JK0 0601/"),
    ("2D", "/FIN7K/ETA01/081226/EFHK/EPKK /EPKK/2JK0 0601/X"),
    ("52", "2612082055931"),
    ("2F", "PACEPOSREQ"),
    ("44", "PSO01,080553,MESSAGE, HELLO THERE  "),
    ("4R", "C32AAA 1OSAFL AC0189/07/08 YYZ YEG 152 0556Z X"),
    ("4R", "C32APF 1APUOF 841 0556Z X"),
    (
        "QQ",
        "KSEAKMSP0010 0195 --OS KMSP /OPN0147/DO 0012/PB 0010/CO ----/PO 0012/MS 0011/APH 0170558",
    ),
    (
        "QP",
        "KPHXKDFW0442 0186      OS KDFW /DC 0439/PB 0442/CC 0439/PC 0438/APH 0146218",
    ),
    ("QS", "KDFWKDSM0417 OS KDSM /FUL 146/MO 0400"),
    (
        "QR",
        "KDFWKDSM0417 OS KDSM/DC 04:39:12/FN AA123/A1 x/DO 0439,",
    ),
    (
        "16",
        "PC0747/08DEC26 05:59:24,21170,0655, 158,N 28.363,W 82.087",
    ),
    ("16", "055918,21170,0655, 158,N3835.95 W07858.88"),
    (
        "17",
        "055900,39007,0729, 12320,N 49.037,E 9.659,08DEC26,34310, 54,- 66",
    ),
    (
        "21",
        "POSN 33.498W115.566, 124,055924,36998,26032, 57,-51,063742,KPHX",
    ),
    (
        "38",
        "/AY1671/081226/E 15.310/N 54.118/36025/-------/ /- 61/33077/ 96 /100/",
    ),
    (
        "27",
        "POS01AFL1000 /07080544UUEEUMKK FUEL 81 TEMP- 5 WDIR 270 WSPD 40 LATN 57.473 LONE 20.414 ETA0619 TUR ALT 33994",
    ),
    (
        "41",
        "RKSI/VVDN/08DEC26/----/27053/ 44/- 49/0558/0753/N 21.580/E119.282/38002/45400/",
    ),
    (
        "11",
        "POS CAS 274,LAT N 26.893,LON E121.157,ALT 32148,UTC 055809,X UTC 055810",
    ),
    ("2F", "0557+3976-7211/41348"),
    (
        "H1",
        "(POS-KLM569 -5020N00303E/055331 F370 RMK/FUEL 6.4 M0.81)",
    ),
    (
        "80",
        "3N01 POSRPT 0581/27 KIAD/MSLP\r\n/POS N3239.4W11539.7",
    ),
    (
        "18",
        "POX,CSN3097 ,08DEC26,055609,ZGGG,RCTP,N023.63,E0119.88,290,1,2,3,4,5,6,7,8",
    ),
    ("12", "P,E,2026-12-08 05:59:05,4650,R,N 38.798 W 104.699,"),
];

fn json<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap()
}

/// `POS N38160W077075`: a space after `POS` that we read and xng does not.
fn spaced_pos(text: &str) -> bool {
    text.strip_prefix("POS")
        .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

/// A coordinate with a sign or point among its digits, 60 or more minutes, or off the globe:
/// xng reads a position out of it, we read none.
fn damaged_coordinate(text: &str) -> bool {
    text.split([',', '/']).any(|part| {
        let part = part.strip_prefix("POS").unwrap_or(part);
        let part = part.strip_prefix("PS").unwrap_or(part).trim();
        let numbers: Vec<&str> = part
            .split_inclusive(['N', 'S', 'E', 'W'])
            .skip(1)
            .map(|field| field.trim_end_matches(['N', 'S', 'E', 'W', ' ']))
            .collect();
        part.starts_with(['N', 'S', 'E', 'W']) && !numbers.iter().zip([90.0, 180.0]).all(sound)
    })
}

/// `43312`, `5043.5` or `123174`: degrees below `most`, then minutes and their tenths.
fn sound((&number, most): (&&str, f64)) -> bool {
    let (whole, tenths) = number.split_once('.').unwrap_or((number, ""));
    let digits = whole
        .bytes()
        .chain(tenths.bytes())
        .all(|c| c.is_ascii_digit());
    let degrees = if most > 90.0 { 3 } else { 2 };
    let minutes = whole.get(degrees..degrees + 2).unwrap_or("0");
    digits
        && whole
            .get(..degrees)
            .and_then(|d| d.parse().ok())
            .is_some_and(|d: f64| d < most)
        && minutes.parse().is_ok_and(|m: f64| m < 60.0)
}

/// xng's answer, or `None` where xng panics (it slices some texts inside a character).
fn xng<T>(read: impl FnOnce() -> T + std::panic::UnwindSafe) -> Option<T> {
    std::panic::catch_unwind(read).ok()
}

fn assert_same(label: &str, text: &str) {
    let ours = json(&oooi::decode(label, text));
    if let Some(theirs) = xng(|| json(&xng_acars::oooi::decode(label, text))) {
        assert_eq!(ours, theirs, "oooi {label} {text:?}");
    }
    let ours = position::decode(label, text).map(|p| (p.latitude, p.longitude));
    if let Some(theirs) =
        xng(|| xng_acars::position::decode(label, text).map(|p| (p.latitude, p.longitude)))
        && !spaced_pos(text)
        && (ours == theirs || !damaged_coordinate(text))
    {
        assert_eq!(ours, theirs, "position {label} {text:?}");
    }
    let ours = json(&short_ops::parse(label, text));
    if let Some(theirs) = xng(|| json(&xng_acars::short_ops::parse(label, text))) {
        assert_eq!(ours, theirs, "short ops {label} {text:?}");
    }
    let ours = json(&qseries::decode(label, text));
    if let Some(theirs) = xng(|| json(&xng_acars::qseries::decode(label, text))) {
        assert_eq!(ours, theirs, "qseries {label} {text:?}");
    }
}

/// Every cut, every deleted character, and every edit inserted or swapped in at each place.
fn variants(text: &str) -> Vec<String> {
    let bounds: Vec<usize> = text
        .char_indices()
        .map(|(i, _)| i)
        .chain([text.len()])
        .collect();
    let mut out = Vec::new();
    for (n, &at) in bounds.iter().enumerate() {
        out.push(text[..at].to_owned());
        let next = bounds.get(n + 1).copied();
        if let Some(next) = next {
            out.push(format!("{}{}", &text[..at], &text[next..]));
        }
        for edit in EDITS {
            out.push(format!("{}{edit}{}", &text[..at], &text[at..]));
            if let Some(next) = next {
                out.push(format!("{}{edit}{}", &text[..at], &text[next..]));
            }
        }
    }
    out
}

fn fixture_texts() -> Vec<(String, String)> {
    let mut texts = Vec::new();
    for json in [
        include_str!("fixtures/short-label-ops-fixtures.json"),
        include_str!("fixtures/qseries-fixtures.json"),
        include_str!("fixtures/position-round4-fixtures.json"),
    ] {
        let doc: Value = serde_json::from_str(json).unwrap();
        let cases = match doc {
            Value::Array(cases) => cases,
            doc => doc["cases"].as_array().unwrap().clone(),
        };
        texts.extend(cases.iter().map(|c| {
            (
                c["label"].as_str().unwrap().to_owned(),
                c["text"].as_str().unwrap().to_owned(),
            )
        }));
    }
    texts
}

#[test]
fn samples_read_like_xng_on_every_label() {
    let reports: Vec<String> =
        serde_json::from_str(include_str!("fixtures/report-samples.json")).unwrap();
    let texts = SAMPLES
        .iter()
        .map(|&(_, text)| text.to_owned())
        .chain(fixture_texts().into_iter().map(|(_, text)| text))
        .chain(reports);
    for text in texts {
        for label in LABELS {
            assert_same(label, &text);
        }
    }
}

#[test]
fn bent_samples_read_like_xng() {
    let fixtures = fixture_texts();
    let all = SAMPLES
        .iter()
        .map(|&(label, text)| (label, text))
        .chain(fixtures.iter().map(|(l, t)| (l.as_str(), t.as_str())));
    for (label, text) in all {
        for bent in variants(text) {
            assert_same(label, &bent);
        }
    }
}
