#![deny(unsafe_op_in_unsafe_fn)]

use super::Memory;

#[cfg(target_os = "macos")]
pub fn memory() -> Memory {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = size_of::<libc::proc_taskinfo>() as libc::c_int;
    // SAFETY: This flavor writes a proc_taskinfo to the aligned buffer of exactly that size.
    let written = unsafe {
        libc::proc_pidinfo(
            std::process::id() as libc::c_int,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    Memory {
        // SAFETY: Only read the result after the kernel filled the entire structure.
        ram_bytes: (written == size).then(|| unsafe { info.assume_init().pti_resident_size }),
        gpu_bytes: None,
    }
}

#[cfg(windows)]
pub fn memory() -> Memory {
    use windows::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: size,
        ..Default::default()
    };
    // SAFETY: The process pseudo-handle needs no close and the writable buffer matches cb.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    Memory {
        ram_bytes: ok.as_bool().then_some(counters.WorkingSetSize as u64),
        gpu_bytes: gpu_memory(),
    }
}

#[cfg(windows)]
fn gpu_memory() -> Option<u64> {
    use windows::{Win32::Graphics::Dxgi::*, core::Interface};
    // SAFETY: All DXGI interfaces are owned on this thread. Query only the primary
    // node of each physical adapter with a live, correctly sized output structure.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut total = None;
        for index in 0.. {
            let adapter = match factory.EnumAdapters1(index) {
                Ok(adapter) => adapter,
                Err(err) if err.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(_) => return None,
            };
            if adapter.GetDesc1().ok()?.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            adapter
                .cast::<IDXGIAdapter3>()
                .ok()?
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)
                .ok()?;
            *total.get_or_insert(0) += info.CurrentUsage;
        }
        total
    }
}
