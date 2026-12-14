export interface Shell {
  label?: string;
  lines: string;
  dynamicVersion?: boolean;
}

export const FALLBACK_VERSION = "2.5.3";

export function withVersion(lines: string, version: string): string {
  return lines.replace(/^VERSION=[^\n]+/m, `VERSION=${version}`);
}

export interface Install {
  id: string;
  tab: string;
  title: string;
  note: string;
  shells: Shell[];
  more?: { href: string; label: string };
}

export const INSTALLS: Install[] = [
  {
    id: "brew",
    tab: "Homebrew",
    title: "Homebrew",
    note: "App on macOS. Server on macOS or Linux.",
    shells: [
      { label: "App", lines: "brew install sdrmm-app" },
      { label: "Server", lines: "brew install sdrmm\nbrew services start sdrmm" },
    ],
  },
  {
    id: "apt",
    tab: "APT",
    title: "Debian and Ubuntu",
    note: "Signed APT repo (x86-64, ARM64).",
    shells: [
      {
        lines: `curl -fsSL https://downloads.sdrmm.com/packages/key.gpg \\
  | sudo tee /usr/share/keyrings/sdrmm.gpg > /dev/null
echo "deb [signed-by=/usr/share/keyrings/sdrmm.gpg] \\
https://downloads.sdrmm.com/packages/deb stable main" \\
  | sudo tee /etc/apt/sources.list.d/sdrmm.list
sudo apt update`,
      },
      { label: "App", lines: "sudo apt install sdrmm-app" },
      { label: "Server", lines: "sudo apt install sdrmm\nsudo systemctl enable --now sdrmm" },
    ],
  },
  {
    id: "dnf",
    tab: "DNF",
    title: "Fedora",
    note: "Signed RPM repo (x86-64, ARM64).",
    shells: [
      {
        lines: `sudo dnf config-manager addrepo \\
  --from-repofile=https://downloads.sdrmm.com/packages/rpm/sdrmm.repo`,
      },
      { label: "App", lines: "sudo dnf install sdrmm-app" },
      { label: "Server", lines: "sudo dnf install sdrmm\nsudo systemctl enable --now sdrmm" },
    ],
  },
  {
    id: "nix",
    tab: "Nix",
    title: "Nix",
    note: "Linux flake (x86-64, ARM64).",
    shells: [
      {
        dynamicVersion: true,
        lines: `VERSION=${FALLBACK_VERSION}
nix --extra-experimental-features 'nix-command flakes' profile install \\
  "https://github.com/Newspicel/sdrmm/releases/download/v$VERSION/sdrmm-$VERSION-src.tar.gz"
sdrmm-desktop`,
      },
    ],
    more: { href: "/docs/start/install#nix", label: "NixOS options" },
  },
  {
    id: "container",
    tab: "Container",
    title: "Container",
    note: "Docker Compose with USB passthrough.",
    shells: [
      {
        lines: `git clone https://github.com/Newspicel/sdrmm.git
cd sdrmm
docker compose pull
docker compose up -d`,
      },
    ],
    more: { href: "/docs/server/deployment", label: "Docker, auth, and HTTPS" },
  },
];

export function installFor(agent: string): string {
  if (/Android|iPhone|iPad/.test(agent)) {
    return "brew";
  }
  if (/Windows/.test(agent)) {
    return "container";
  }
  if (/Fedora|Red Hat|CentOS|Rocky|AlmaLinux|SUSE/i.test(agent)) {
    return "dnf";
  }
  if (/Linux|X11|CrOS/.test(agent)) {
    return "apt";
  }
  return "brew";
}
