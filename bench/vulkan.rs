macro_rules! linked {
    (@fallback $call:expr) => { return $call };
    ($($tokens:tt)*) => { $($tokens)* };
}
use risco::Error;
#[path = "../src/platform/vulkan/device.rs"]
mod device;
#[allow(dead_code)]
#[path = "../src/platform/vulkan/ffi.rs"]
mod ffi;
#[cfg(not(windows))]
mod memory;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[cfg(not(windows))]
fn memory(tag: &str) -> Result<()> {
    let text = std::fs::read_to_string("/proc/self/smaps_rollup")?;
    let [rss, pss, uss] = memory::kib(&text)?;
    println!("{tag} KiB RSS {rss} PSS {pss} USS {uss}");
    Ok(())
}

#[cfg(windows)]
fn memory(tag: &str) -> Result<()> {
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        faults: u32,
        peak: usize,
        working_set: usize,
        quotas_and_pagefile: [usize; 6],
        private: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            data: *mut Counters,
            bytes: u32,
        ) -> i32;
    }
    const _: () = assert!(size_of::<Counters>() == 80);
    let mut data = Counters {
        size: size_of::<Counters>() as u32,
        ..Default::default()
    };
    // SAFETY: Counters matches PROCESS_MEMORY_COUNTERS_EX in psapi.h.
    // The current-process pseudo-handle does not need closing.
    if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut data, data.size) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    println!(
        "{tag} KiB working_set {} private_commit {}",
        data.working_set / 1024,
        data.private / 1024
    );
    Ok(())
}

fn main() -> Result<()> {
    memory("start")?;
    let mut context = device::Context::new([])?;
    let devices = context.devices()?;
    let physical = *devices.first().ok_or("no Vulkan device")?;
    println!("Using device 0 of {}", devices.len());
    memory("enumeration")?;
    if !context.connect(physical)? {
        return Err("no graphics queue".into());
    }
    eprintln!("Vulkan {:?}", context.name());
    memory("device")
}
