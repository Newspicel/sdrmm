/// Codes 0xA0 to 0xFF of an ISO 8859 part past the first. A replacement character stands where
/// the part assigns none.
pub(super) const fn iso8859(part: u8) -> Option<&'static str> {
    Some(match part {
        2 => PART_2,
        3 => PART_3,
        4 => PART_4,
        5 => PART_5,
        6 => PART_6,
        7 => PART_7,
        8 => PART_8,
        9 => PART_9,
        10 => PART_10,
        11 => PART_11,
        13 => PART_13,
        14 => PART_14,
        15 => PART_15,
        _ => return None,
    })
}

const PART_2: &str = "\u{a0}Ą˘Ł¤ĽŚ§¨ŠŞŤŹ\u{ad}ŽŻ\
     °ą˛ł´ľśˇ¸šşťź˝žż\
     ŔÁÂĂÄĹĆÇČÉĘËĚÍÎĎ\
     ĐŃŇÓÔŐÖ×ŘŮÚŰÜÝŢß\
     ŕáâăäĺćçčéęëěíîď\
     đńňóôőö÷řůúűüýţ˙";

const PART_3: &str = "\u{a0}Ħ˘£¤\u{fffd}Ĥ§¨İŞĞĴ\u{ad}\u{fffd}Ż\
     °ħ²³´µĥ·¸ışğĵ½\u{fffd}ż\
     ÀÁÂ\u{fffd}ÄĊĈÇÈÉÊËÌÍÎÏ\
     \u{fffd}ÑÒÓÔĠÖ×ĜÙÚÛÜŬŜß\
     àáâ\u{fffd}äċĉçèéêëìíîï\
     \u{fffd}ñòóôġö÷ĝùúûüŭŝ˙";

const PART_4: &str = "\u{a0}ĄĸŖ¤ĨĻ§¨ŠĒĢŦ\u{ad}Ž¯\
     °ą˛ŗ´ĩļˇ¸šēģŧŊžŋ\
     ĀÁÂÃÄÅÆĮČÉĘËĖÍÎĪ\
     ĐŅŌĶÔÕÖ×ØŲÚÛÜŨŪß\
     āáâãäåæįčéęëėíîī\
     đņōķôõö÷øųúûüũū˙";

const PART_5: &str = "\u{a0}ЁЂЃЄЅІЇЈЉЊЋЌ\u{ad}ЎЏ\
     АБВГДЕЖЗИЙКЛМНОП\
     РСТУФХЦЧШЩЪЫЬЭЮЯ\
     абвгдежзийклмноп\
     рстуфхцчшщъыьэюя\
     №ёђѓєѕіїјљњћќ§ўџ";

const PART_6: &str = "\u{a0}\u{fffd}\u{fffd}\u{fffd}¤\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}،\u{ad}\u{fffd}\u{fffd}\
     \u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{61b}\u{fffd}\u{fffd}\u{fffd}\u{61f}\
     \u{fffd}\u{621}\u{622}\u{623}\u{624}\u{625}\u{626}\u{627}\u{628}\u{629}\u{62a}\u{62b}\u{62c}\u{62d}\u{62e}\u{62f}\
     \u{630}\u{631}\u{632}\u{633}\u{634}\u{635}\u{636}\u{637}\u{638}\u{639}\u{63a}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\
     \u{640}\u{641}\u{642}\u{643}\u{644}\u{645}\u{646}\u{647}\u{648}\u{649}\u{64a}\u{64b}\u{64c}\u{64d}\u{64e}\u{64f}\
     \u{650}\u{651}\u{652}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}";

const PART_7: &str = "\u{a0}‘’£€₯¦§¨©ͺ«¬\u{ad}\u{fffd}―\
     °±²³΄΅Ά·ΈΉΊ»Ό½ΎΏ\
     ΐΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟ\
     ΠΡ\u{fffd}ΣΤΥΦΧΨΩΪΫάέήί\
     ΰαβγδεζηθικλμνξο\
     πρςστυφχψωϊϋόύώ\u{fffd}";

const PART_8: &str = "\u{a0}\u{fffd}¢£¤¥¦§¨©×«¬\u{ad}®¯\
     °±²³´µ¶·¸¹÷»¼½¾\u{fffd}\
     \u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\
     \u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}‗\
     \u{5d0}\u{5d1}\u{5d2}\u{5d3}\u{5d4}\u{5d5}\u{5d6}\u{5d7}\u{5d8}\u{5d9}\u{5da}\u{5db}\u{5dc}\u{5dd}\u{5de}\u{5df}\
     \u{5e0}\u{5e1}\u{5e2}\u{5e3}\u{5e4}\u{5e5}\u{5e6}\u{5e7}\u{5e8}\u{5e9}\u{5ea}\u{fffd}\u{fffd}\u{200e}\u{200f}\u{fffd}";

const PART_9: &str = "\u{a0}¡¢£¤¥¦§¨©ª«¬\u{ad}®¯\
     °±²³´µ¶·¸¹º»¼½¾¿\
     ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏ\
     ĞÑÒÓÔÕÖ×ØÙÚÛÜİŞß\
     àáâãäåæçèéêëìíîï\
     ğñòóôõö÷øùúûüışÿ";

const PART_10: &str = "\u{a0}ĄĒĢĪĨĶ§ĻĐŠŦŽ\u{ad}ŪŊ\
     °ąēģīĩķ·ļđšŧž―ūŋ\
     ĀÁÂÃÄÅÆĮČÉĘËĖÍÎÏ\
     ÐŅŌÓÔÕÖŨØŲÚÛÜÝÞß\
     āáâãäåæįčéęëėíîï\
     ðņōóôõöũøųúûüýþĸ";

const PART_11: &str = "\u{a0}กขฃคฅฆงจฉชซฌญฎฏ\
     ฐฑฒณดตถทธนบปผฝพฟ\
     ภมยรฤลฦวศษสหฬอฮฯ\
     ะ\u{e31}าำ\u{e34}\u{e35}\u{e36}\u{e37}\u{e38}\u{e39}\u{e3a}\u{fffd}\u{fffd}\u{fffd}\u{fffd}฿\
     เแโใไๅๆ\u{e47}\u{e48}\u{e49}\u{e4a}\u{e4b}\u{e4c}\u{e4d}\u{e4e}๏\
     ๐๑๒๓๔๕๖๗๘๙๚๛\u{fffd}\u{fffd}\u{fffd}\u{fffd}";

const PART_13: &str = "\u{a0}”¢£¤„¦§Ø©Ŗ«¬\u{ad}®Æ\
     °±²³“µ¶·ø¹ŗ»¼½¾æ\
     ĄĮĀĆÄÅĘĒČÉŹĖĢĶĪĻ\
     ŠŃŅÓŌÕÖ×ŲŁŚŪÜŻŽß\
     ąįāćäåęēčéźėģķīļ\
     šńņóōõö÷ųłśūüżž’";

const PART_14: &str = "\u{a0}Ḃḃ£ĊċḊ§Ẁ©ẂḋỲ\u{ad}®Ÿ\
     ḞḟĠġṀṁ¶ṖẁṗẃṠỳẄẅṡ\
     ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏ\
     ŴÑÒÓÔÕÖṪØÙÚÛÜÝŶß\
     àáâãäåæçèéêëìíîï\
     ŵñòóôõöṫøùúûüýŷÿ";

const PART_15: &str = "\u{a0}¡¢£€¥Š§š©ª«¬\u{ad}®¯\
     °±²³Žµ¶·ž¹º»ŒœŸ¿\
     ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏ\
     ÐÑÒÓÔÕÖ×ØÙÚÛÜÝÞß\
     àáâãäåæçèéêëìíîï\
     ðñòóôõö÷øùúûüýþÿ";

/// Codes 0xA0 to 0xFF of the default table, ISO 6937 with the euro sign. Row 0xC0 holds the
/// accents of [`ACCENTS`].
pub(super) const ISO_6937: &str = "\u{a0}¡¢£€¥\u{fffd}§¤‘“«←↑→↓\
     °±²³×µ¶·÷’”»¼½¾¿\
     \u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\
     ―¹®©™♪¬¦\u{fffd}\u{fffd}\u{fffd}\u{fffd}⅛⅜⅝⅞\
     ΩÆĐªĦ\u{fffd}ĲĿŁØŒºÞŦŊŉ\
     ĸæđðħıĳŀłøœßþŧŋ\u{ad}";

/// An accent that comes before its letter: its code, its combining mark, and the letters Unicode
/// has a composed form for, next to those forms.
pub(super) struct Accent {
    pub(super) code: u8,
    pub(super) mark: char,
    pub(super) letters: &'static str,
    pub(super) composed: &'static str,
}

pub(super) const ACCENTS: [Accent; 13] = [
    Accent {
        code: 0xC1,
        mark: '\u{300}',
        letters: "aeinouwyAEINOUWY",
        composed: "àèìǹòùẁỳÀÈÌǸÒÙẀỲ",
    },
    Accent {
        code: 0xC2,
        mark: '\u{301}',
        letters: "acegiklmnoprsuwyzACEGIKLMNOPRSUWYZ",
        composed: "áćéǵíḱĺḿńóṕŕśúẃýźÁĆÉǴÍḰĹḾŃÓṔŔŚÚẂÝŹ",
    },
    Accent {
        code: 0xC3,
        mark: '\u{302}',
        letters: "aceghijosuwyzACEGHIJOSUWYZ",
        composed: "âĉêĝĥîĵôŝûŵŷẑÂĈÊĜĤÎĴÔŜÛŴŶẐ",
    },
    Accent {
        code: 0xC4,
        mark: '\u{303}',
        letters: "aeinouvyAEINOUVY",
        composed: "ãẽĩñõũṽỹÃẼĨÑÕŨṼỸ",
    },
    Accent {
        code: 0xC5,
        mark: '\u{304}',
        letters: "aegiouyAEGIOUY",
        composed: "āēḡīōūȳĀĒḠĪŌŪȲ",
    },
    Accent {
        code: 0xC6,
        mark: '\u{306}',
        letters: "aegiouAEGIOU",
        composed: "ăĕğĭŏŭĂĔĞĬŎŬ",
    },
    Accent {
        code: 0xC7,
        mark: '\u{307}',
        letters: "abcdefghmnoprstwxyzABCDEFGHIMNOPRSTWXYZ",
        composed: "ȧḃċḋėḟġḣṁṅȯṗṙṡṫẇẋẏżȦḂĊḊĖḞĠḢİṀṄȮṖṘṠṪẆẊẎŻ",
    },
    Accent {
        code: 0xC8,
        mark: '\u{308}',
        letters: "aehiotuwxyAEHIOUWXY",
        composed: "äëḧïöẗüẅẍÿÄËḦÏÖÜẄẌŸ",
    },
    Accent {
        code: 0xCA,
        mark: '\u{30a}',
        letters: "auwyAU",
        composed: "åůẘẙÅŮ",
    },
    Accent {
        code: 0xCB,
        mark: '\u{327}',
        letters: "cdeghklnrstCDEGHKLNRST",
        composed: "çḑȩģḩķļņŗşţÇḐȨĢḨĶĻŅŖŞŢ",
    },
    Accent {
        code: 0xCD,
        mark: '\u{30b}',
        letters: "ouOU",
        composed: "őűŐŰ",
    },
    Accent {
        code: 0xCE,
        mark: '\u{328}',
        letters: "aeiouAEIOU",
        composed: "ąęįǫųĄĘĮǪŲ",
    },
    Accent {
        code: 0xCF,
        mark: '\u{30c}',
        letters: "acdeghijklnorstuzACDEGHIKLNORSTUZ",
        composed: "ǎčďěǧȟǐǰǩľňǒřšťǔžǍČĎĚǦȞǏǨĽŇǑŘŠŤǓŽ",
    },
];
