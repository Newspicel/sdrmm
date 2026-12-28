/// Memory this process can count on, the limit of its container included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub total: u64,
    /// What is left to take without pushing anything out, where the system tells.
    pub available: Option<u64>,
}

/// Reads the memory of this machine, or `None` where the system does not tell.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[must_use]
pub fn read() -> Option<Memory> {
    let machine = linux::machine(&std::fs::read_to_string("/proc/meminfo").ok()?)?;
    let groups = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    Some(linux::within(
        machine,
        std::path::Path::new("/sys/fs/cgroup"),
        &groups,
    ))
}

#[cfg(target_os = "macos")]
#[must_use]
pub fn read() -> Option<Memory> {
    let mut total = 0u64;
    let mut size = size_of::<u64>();
    let code = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut total).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (code == 0 && total > 0).then_some(Memory {
        total,
        available: None,
    })
}

#[cfg(target_os = "windows")]
#[must_use]
pub fn read() -> Option<Memory> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    (unsafe { GlobalMemoryStatusEx(&raw mut status) } != 0).then_some(Memory {
        total: status.ullTotalPhys,
        available: Some(status.ullAvailPhys),
    })
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "windows"
)))]
#[must_use]
pub fn read() -> Option<Memory> {
    None
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
mod linux {
    use std::{fs, path::Path};

    use super::Memory;

    /// The files one version of the cgroup interface keeps a group's memory in.
    struct Interface {
        limit: &'static str,
        used: &'static str,
        reclaimable: &'static str,
    }

    const V1: Interface = Interface {
        limit: "memory.limit_in_bytes",
        used: "memory.usage_in_bytes",
        reclaimable: "total_inactive_file",
    };
    const V2: Interface = Interface {
        limit: "memory.max",
        used: "memory.current",
        reclaimable: "inactive_file",
    };

    pub(super) fn machine(meminfo: &str) -> Option<Memory> {
        let kib = |name: &str| {
            let rest = meminfo.lines().find_map(|line| line.strip_prefix(name))?;
            rest.split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()?
                .checked_mul(1024)
        };
        Some(Memory {
            total: kib("MemTotal:")?,
            available: kib("MemAvailable:"),
        })
    }

    /// Narrows `machine` to the tightest group `groups`, the text of `/proc/self/cgroup`, puts
    /// this process in. A container may not see its own path, so every parent up to the mount
    /// counts too.
    pub(super) fn within(machine: Memory, mount: &Path, groups: &str) -> Memory {
        let mut memory = machine;
        for line in groups.lines() {
            let mut fields = line.splitn(3, ':').skip(1);
            let (Some(controllers), Some(path)) = (fields.next(), fields.next()) else {
                continue;
            };
            let (base, interface) = if controllers.is_empty() {
                (mount.to_path_buf(), V2)
            } else if controllers.split(',').any(|name| name == "memory") {
                (mount.join("memory"), V1)
            } else {
                continue;
            };
            let group = base.join(path.trim_start_matches('/'));
            for dir in group.ancestors().take_while(|dir| dir.starts_with(&base)) {
                narrow(&mut memory, dir, &interface);
            }
        }
        memory
    }

    fn narrow(memory: &mut Memory, dir: &Path, interface: &Interface) {
        let number = |file: &str| -> Option<u64> {
            fs::read_to_string(dir.join(file)).ok()?.trim().parse().ok()
        };
        let Some(limit) = number(interface.limit) else {
            return;
        };
        memory.total = memory.total.min(limit);
        let Some(used) = number(interface.used) else {
            return;
        };
        let reclaimable = fs::read_to_string(dir.join("memory.stat"))
            .ok()
            .and_then(|stat| {
                stat.lines().find_map(|line| {
                    let (name, value) = line.split_once(' ')?;
                    (name == interface.reclaimable)
                        .then(|| value.trim().parse::<u64>().ok())
                        .flatten()
                })
            })
            .unwrap_or(0);
        let left = limit.saturating_sub(used.saturating_sub(reclaimable));
        memory.available = Some(memory.available.map_or(left, |known| known.min(left)));
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    use super::*;

    const MEMINFO: &str = "MemTotal:        3882116 kB\nMemFree:          212340 kB\n\
                           MemAvailable:    2911232 kB\n";

    struct Mount(PathBuf);

    impl Mount {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("sdrmm-{name}-{}", std::process::id()));
            fs::create_dir_all(&dir).expect("a directory");
            Self(dir)
        }

        fn put(&self, file: &str, text: &str) {
            let path = self.0.join(file);
            fs::create_dir_all(path.parent().unwrap_or(Path::new("/"))).expect("a directory");
            fs::write(path, text).expect("a file");
        }
    }

    impl Drop for Mount {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn machine() -> Memory {
        linux::machine(MEMINFO).expect("a machine")
    }

    #[test]
    fn meminfo_gives_the_machine() {
        assert_eq!(machine().total, 3_882_116 * 1024);
        assert_eq!(machine().available, Some(2_911_232 * 1024));
        assert_eq!(linux::machine("nothing here"), None);
    }

    #[test]
    fn the_tightest_group_above_the_process_limits_it() {
        let mount = Mount::new("cgroup-v2");
        mount.put("outer/memory.max", "1073741824\n");
        mount.put("outer/memory.current", "900000000\n");
        mount.put("outer/memory.stat", "anon 5\ninactive_file 400000000\n");
        mount.put("outer/inner/memory.max", "max\n");
        let memory = linux::within(machine(), &mount.0, "0::/outer/inner\n");
        assert_eq!(memory.total, 1 << 30);
        assert_eq!(memory.available, Some((1 << 30) - 500_000_000));
    }

    #[test]
    fn an_old_group_the_container_cannot_name_still_counts() {
        let mount = Mount::new("cgroup-v1");
        mount.put("memory/memory.limit_in_bytes", "536870912\n");
        mount.put("memory/memory.usage_in_bytes", "36870912\n");
        let groups = "5:cpu,cpuacct:/docker/ab\n4:memory:/docker/ab\n";
        let memory = linux::within(machine(), &mount.0, groups);
        assert_eq!(memory.total, 1 << 29);
        assert_eq!(memory.available, Some(500_000_000));
    }

    #[test]
    fn without_a_limit_the_machine_counts() {
        let mount = Mount::new("cgroup-none");
        mount.put("memory.max", "max\n");
        assert_eq!(linux::within(machine(), &mount.0, "0::/\n"), machine());
    }

    #[test]
    fn this_machine_tells_its_memory() {
        let memory = read().expect("a machine this is tested on");
        assert!(memory.total > 1 << 28, "{memory:?}");
    }
}
