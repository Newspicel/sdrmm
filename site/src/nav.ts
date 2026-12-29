import { REPOSITORY } from "./seo";

export interface Link {
  label: string;
  href: string;
}

export interface LinkGroup {
  title: string;
  links: Link[];
}

export const DISCORD = "https://discord.gg/dYaRyGwBNw";
export const DOWNLOAD: Link = { label: "Download", href: "/download" };
export const BENCHMARKS: Link = { label: "Benchmarks", href: "/benchmarks" };
export const MODES: Link = { label: "Modes", href: "/docs/modes" };
export const BUSINESS: Link = { label: "Business", href: "/business" };
export const PROGRAMMER: Link = { label: "Radio programmer", href: "https://cps.sdrmm.com" };
export const CONTACT = `${BUSINESS.href}#contact`;

export const PRIMARY: Link[] = [
  { label: "Docs", href: "/docs/" },
  MODES,
  { label: "Hardware", href: "/docs/radios" },
  BENCHMARKS,
  BUSINESS,
];

export const COMMUNITY: Link[] = [
  { label: "GitHub", href: REPOSITORY },
  { label: "Discord", href: DISCORD },
];

export const FOOTER: LinkGroup[] = [
  {
    title: "Software",
    links: [DOWNLOAD, PROGRAMMER, MODES, BENCHMARKS, { label: "Changelog", href: "/changelog" }],
  },
  {
    title: "Guides",
    links: [
      { label: "Docs", href: "/docs/" },
      { label: "First receiver", href: "/docs/start/first-receiver" },
      { label: "Troubleshooting", href: "/docs/reference/troubleshooting" },
      { label: "Build from source", href: "/docs/develop/building" },
    ],
  },
  {
    title: "Services",
    links: [BUSINESS],
  },
  { title: "Community", links: COMMUNITY },
];

export const LEGAL: Link[] = [
  { label: "Imprint", href: "/imprint" },
  { label: "Privacy", href: "/privacy" },
];

function page(path: string): string {
  return path.replace(/\.html$/, "").replace(/\/(index)?$/, "") || "/";
}

const DOCS_ROOT = "/docs";

/** Docs pages with a header link of their own, which the Docs link then leaves alone. */
const DOC_SECTIONS = PRIMARY.map((link) => page(link.href)).filter((href) =>
  href.startsWith(`${DOCS_ROOT}/`),
);

function within(target: string, current: string): boolean {
  return current === target || current.startsWith(`${target}/`);
}

export function isCurrent(href: string, pathname: string): boolean {
  if (!href.startsWith("/")) {
    return false;
  }
  const target = page(href);
  const current = page(pathname);
  if (target === DOCS_ROOT) {
    return within(target, current) && !DOC_SECTIONS.some((section) => within(section, current));
  }
  return DOC_SECTIONS.includes(target) ? within(target, current) : target === current;
}
