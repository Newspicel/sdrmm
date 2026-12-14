import { DISCORD } from "./nav";

export interface Voice {
  quote: string;
  who: string;
  where: string;
  href: string;
}

export const VOICES: Voice[] = [
  {
    quote:
      "The first SDR that works in an intuitive way. I stopped using SDR software because they all failed to work properly.",
    who: "@david3rd",
    where: "X",
    href: "https://x.com/david3rd/status/2100811276473544745",
  },
  {
    quote: "This NEW SDR Software Is AMAZING!",
    who: "Muhammed Mustaqim",
    where: "YouTube",
    href: "https://www.youtube.com/watch?v=v74qFAfc52Y",
  },
  {
    quote: "This is probably the best software so far. Thank you.",
    who: "YouTube viewer",
    where: "YouTube",
    href: "https://www.youtube.com/watch?v=v74qFAfc52Y",
  },
  {
    quote: "So it's what GNU Radio should have been.",
    who: "YouTube viewer",
    where: "YouTube",
    href: "https://www.youtube.com/watch?v=v74qFAfc52Y",
  },
  {
    quote: "Light years more capable and is also flow graph based.",
    who: "@david3rd",
    where: "X",
    href: "https://x.com/david3rd/status/2102255787372630269",
  },
  {
    quote:
      "This is one of the best SDR tools I've used lately! The node-based canvas is actually pleasant to work in.",
    who: "@salaheldinaz",
    where: "X",
    href: "https://x.com/salaheldinaz/status/2116167878625968543",
  },
  {
    quote:
      "I'm pretty new to the sdr world and been looking for a main workhorse as far as software goes, and I think this might be it!",
    who: "j2T-QkTx38_atdg72G",
    where: "r/sdr",
    href: "https://www.reddit.com/r/sdr/comments/1whaalq/comment/pa4xaga/",
  },
  {
    quote: "Hell yes this is exactly what I've been wanting!",
    who: "Reddit user",
    where: "r/RTLSDR",
    href: "https://www.reddit.com/r/RTLSDR/comments/1wgfnuz/comment/p9yz53q/",
  },
  {
    quote: "This is really great software, I LOVE it.",
    who: "phpbg",
    where: "GitHub",
    href: "https://github.com/Newspicel/sdrmm/issues/93",
  },
  {
    quote: "Thanks for this great way to use SDRs.",
    who: "poetajuan",
    where: "GitHub",
    href: "https://github.com/Newspicel/sdrmm/issues/110",
  },
  {
    quote: "Fantastic software",
    who: "pbranly",
    where: "GitHub",
    href: "https://github.com/Newspicel/sdrmm/issues/73",
  },
  {
    quote: "Nice application, congratulations.",
    who: "eb3frn",
    where: "GitHub",
    href: "https://github.com/Newspicel/sdrmm/issues/72",
  },
  {
    quote: "This looks amazing! The RTL-SDR driver is in Rust (no FFI)!",
    who: "switch161",
    where: "r/RTLSDR",
    href: "https://www.reddit.com/r/RTLSDR/comments/1wgfnuz/comment/p9wf5fy/",
  },
  {
    quote: "Big fan of this project, it's like if SDRangel was modern and had a friendly UI.",
    who: "teknogeek",
    where: "Discord",
    href: DISCORD,
  },
  {
    quote: "Thank you for the work you're doing! SDRmm is truly fantastic!",
    who: "datosg",
    where: "Discord",
    href: DISCORD,
  },
  {
    quote: "Very impressed with SDRmm",
    who: "drspock",
    where: "Discord",
    href: DISCORD,
  },
  {
    quote: "This is fast becoming my favorite SDR application.",
    who: "drspock",
    where: "Discord",
    href: DISCORD,
  },
  {
    quote:
      "SDRmm is a fantastic SDR program. Impressed with Scope and its ability to show faint signal.",
    who: "Colin",
    where: "Discord",
    href: DISCORD,
  },
  {
    quote: "This is by far the most useful SDR program I have used. Excellent work!",
    who: "NedTokyo",
    where: "Discord",
    href: DISCORD,
  },
  {
    quote: "The best SDR program out there. Finally something that is intuitive and easy to use.",
    who: "d3",
    where: "Discord",
    href: DISCORD,
  },
  {
    quote: "Finally, something that's easy to use and looks modern.",
    who: "fejjo",
    where: "Discord",
    href: DISCORD,
  },
  {
    quote: "Just got this setup on Ubuntu 24.04 using the RTL-SDR. Pretty neat so far.",
    who: "Aytrus",
    where: "Discord",
    href: DISCORD,
  },
  {
    quote: "I've just discovered this fantastic software.",
    who: "choupette-change",
    where: "GitHub",
    href: "https://github.com/Newspicel/sdrmm/issues/126",
  },
];

export function rows(voices: Voice[]): Voice[][] {
  const half = Math.ceil(voices.length / 2);
  return [voices.slice(0, half), voices.slice(half)];
}
