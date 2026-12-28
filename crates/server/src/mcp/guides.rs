pub(super) struct Guide {
    pub id: &'static str,
    pub title: &'static str,
    pub about: &'static str,
    pub text: &'static str,
}

pub(super) const GUIDES: &[Guide] = &[
    Guide {
        id: "build",
        title: "Build on the canvas",
        about: "How nodes, wires and edit_canvas work, with an example.",
        text: include_str!("guides/build.md"),
    },
    Guide {
        id: "find_signals",
        title: "Find out what is on the air",
        about: "Sweep a band, name what is there and decode it.",
        text: include_str!("guides/find_signals.md"),
    },
    Guide {
        id: "trunking",
        title: "Follow a trunked radio system",
        about: "Find the control channel, follow calls, log and record them.",
        text: include_str!("guides/trunking.md"),
    },
    Guide {
        id: "record",
        title: "Record and play back",
        about: "IQ, audio and call recordings.",
        text: include_str!("guides/record.md"),
    },
    Guide {
        id: "satellite",
        title: "Receive a satellite",
        about: "Pick a satellite, predict the pass, follow Doppler, decode.",
        text: include_str!("guides/satellite.md"),
    },
    Guide {
        id: "transmit",
        title: "Transmit",
        about: "Encoder, transmitter, arming and sending.",
        text: include_str!("guides/transmit.md"),
    },
    Guide {
        id: "troubleshoot",
        title: "Find out why nothing is heard",
        about: "From the radio to the log, step by step.",
        text: include_str!("guides/troubleshoot.md"),
    },
];

pub(super) fn guide(id: &str) -> Option<&'static Guide> {
    GUIDES.iter().find(|guide| guide.id == id)
}
