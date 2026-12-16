//! What Windows and macOS report. Blocking: the first graphics query can take a while.
#![deny(unsafe_op_in_unsafe_fn)]

use super::{Decoders, Device, Gpu, Pressure, Sample};

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use objc2::{msg_send, rc::Retained, runtime::NSObject};
    use objc2_foundation::NSString;
    use std::ffi::{CStr, c_void};

    // SAFETY: Signatures match Metal/MTLDevice.h, VideoToolbox/VTUtilities.h and
    // VTDecompressionProperties.h; `Boolean` is an unsigned char.
    #[link(name = "Metal", kind = "framework")]
    unsafe extern "C" {
        fn MTLCreateSystemDefaultDevice() -> *mut NSObject;
    }
    #[link(name = "VideoToolbox", kind = "framework")]
    unsafe extern "C" {
        fn VTIsHardwareDecodeSupported(codec: u32) -> u8;
        fn VTRegisterSupplementalVideoDecoderIfAvailable(codec: u32);
    }

    fn gpu() -> Option<Gpu> {
        // SAFETY: Returns a +1 device or null.
        let device = unsafe { Retained::from_raw(MTLCreateSystemDefaultDevice()) }?;
        // SAFETY: `name` is a non-null NSString property of every MTLDevice.
        let name: Retained<NSString> = unsafe { msg_send![&*device, name] };
        Some(Gpu {
            name: name.to_string(),
            // Graphics drivers are part of macOS and have no version of their own.
            ..Default::default()
        })
    }

    fn decoders() -> Decoders {
        let supported = |codec: &[u8; 4]| {
            // SAFETY: A pure query on a codec code.
            Some(unsafe { VTIsHardwareDecodeSupported(u32::from_be_bytes(*codec)) } != 0)
        };
        // VP9 is only reported, and only used by the player, once registered.
        // SAFETY: Registers Apple's own decoder in this process; safe to repeat.
        unsafe { VTRegisterSupplementalVideoDecoderIfAvailable(u32::from_be_bytes(*b"vp09")) };
        let hevc = supported(b"hvc1");
        Decoders {
            h264: supported(b"avc1"),
            hevc,
            // VideoToolbox doesn't answer for bit depth. Every Apple silicon media engine that
            // decodes HEVC decodes it in 10-bit; Intel Macs vary, so there it stays unknown.
            hevc_10bit: hevc.filter(|_| cfg!(target_arch = "aarch64")),
            vp9: supported(b"vp09"),
            av1: supported(b"av01"),
        }
    }

    fn sysctl<T: Default>(name: &CStr) -> Option<T> {
        let mut value = T::default();
        let mut size = size_of::<T>();
        // SAFETY: The buffer is writable and `size` long; a value of another size is refused.
        let result = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                (&raw mut value).cast::<c_void>(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        (result == 0 && size == size_of::<T>()).then_some(value)
    }

    pub fn detect() -> Device {
        Device {
            cores: super::super::cores(),
            memory_bytes: sysctl::<u64>(c"hw.memsize"),
            gpu: gpu(),
            decoders: decoders(),
        }
    }

    /// macOS's version, such as 15.6.1.
    pub fn system_version() -> Option<String> {
        let version = objc2_foundation::NSProcessInfo::processInfo().operatingSystemVersion();
        Some(format!(
            "{}.{}.{}",
            version.majorVersion, version.minorVersion, version.patchVersion
        ))
    }

    pub fn sample() -> Sample {
        // The level Activity Monitor colours its memory graph by.
        let pressure = match sysctl::<u32>(c"kern.memorystatus_vm_pressure_level") {
            Some(1) => Some(Pressure::Normal),
            Some(2) => Some(Pressure::Elevated),
            Some(4) => Some(Pressure::Critical),
            _ => None,
        };
        // Percent of memory that can be handed out, counting what macOS would reclaim.
        let available = sysctl::<u32>(c"kern.memorystatus_level")
            .filter(|percent| *percent <= 100)
            .zip(sysctl::<u64>(c"hw.memsize"))
            .map(|(percent, total)| total / 100 * u64::from(percent));
        Sample {
            available_bytes: available,
            pressure,
            // AppKit answers only on the main thread; `AppState` fills this in.
            hdr: None,
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use windows::{
        Win32::{
            Foundation::{CloseHandle, HMODULE},
            Graphics::{
                Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0},
                Direct3D11::*,
                Dxgi::{Common::*, *},
            },
            System::{Memory::*, SystemInformation::*},
        },
        core::{BOOL, GUID, Interface},
    };

    /// The adapter playback uses: DXGI lists the default one first.
    fn adapter() -> Option<(IDXGIAdapter1, DXGI_ADAPTER_DESC1)> {
        // SAFETY: Owned COM interfaces used on this thread only.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            let adapter = factory.EnumAdapters1(0).ok()?;
            let description = adapter.GetDesc1().ok()?;
            Some((adapter, description))
        }
    }

    fn driver(adapter: &IDXGIAdapter1) -> Option<String> {
        // SAFETY: The interface id outlives the call.
        let version = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok()? as u64;
        let part = |shift: u32| (version >> shift) & 0xffff;
        Some(format!(
            "{}.{}.{}.{}",
            part(48),
            part(32),
            part(16),
            part(0)
        ))
    }

    /// The device's feature level and video decoders; `None` when no device could be made.
    fn direct3d(adapter: &IDXGIAdapter1) -> Option<(D3D_FEATURE_LEVEL, Decoders)> {
        let (mut device, mut level) = (None::<ID3D11Device>, D3D_FEATURE_LEVEL::default());
        // SAFETY: Out pointers are live locals; the device is released when it drops.
        unsafe {
            D3D11CreateDevice(
                adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut level),
                None,
            )
        }
        .ok()?;
        // Without the video interface nothing is known about decoding.
        let Ok(video) = device?.cast::<ID3D11VideoDevice>() else {
            return Some((level, Decoders::default()));
        };
        let decodes = |profile: GUID, format: DXGI_FORMAT| {
            // SAFETY: The profile id outlives the call.
            unsafe { video.CheckVideoDecoderFormat(&profile, format) }
                .ok()
                .map(BOOL::as_bool)
        };
        // A driver fails the format query for a profile it doesn't list at all.
        // SAFETY: Indexes stay below the count the device reports.
        let count = unsafe { video.GetVideoDecoderProfileCount() };
        let listed: Vec<GUID> = unsafe {
            (0..count)
                .filter_map(|index| video.GetVideoDecoderProfile(index).ok())
                .collect()
        };
        let supports = |profile: GUID, format| {
            if listed.contains(&profile) {
                decodes(profile, format)
            } else if listed.len() != count as usize {
                None
            } else {
                Some(false)
            }
        };
        Some((
            level,
            Decoders {
                h264: supports(D3D11_DECODER_PROFILE_H264_VLD_NOFGT, DXGI_FORMAT_NV12),
                hevc: supports(D3D11_DECODER_PROFILE_HEVC_VLD_MAIN, DXGI_FORMAT_NV12),
                hevc_10bit: supports(D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10, DXGI_FORMAT_P010),
                vp9: supports(D3D11_DECODER_PROFILE_VP9_VLD_PROFILE0, DXGI_FORMAT_NV12),
                av1: supports(D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0, DXGI_FORMAT_NV12),
            },
        ))
    }

    fn memory() -> Option<MEMORYSTATUSEX> {
        let mut status = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: `dwLength` states the writable structure's size.
        unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
        Some(status)
    }

    pub fn detect() -> Device {
        let (mut gpu, mut decoders) = (None, Decoders::default());
        if let Some((adapter, description)) = adapter() {
            let direct3d = direct3d(&adapter);
            let name = &description.Description;
            let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
            gpu = Some(Gpu {
                name: String::from_utf16_lossy(&name[..end]).trim().to_owned(),
                driver: driver(&adapter),
                shared_limit: Some(description.SharedSystemMemory as u64),
                dedicated: Some(description.DedicatedVideoMemory as u64),
                software: description.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0,
                old: direct3d
                    .as_ref()
                    .is_some_and(|(level, _)| level.0 < D3D_FEATURE_LEVEL_11_0.0),
            });
            decoders = direct3d.map(|(_, decoders)| decoders).unwrap_or_default();
        }
        Device {
            cores: super::super::cores(),
            memory_bytes: memory().map(|status| status.ullTotalPhys),
            gpu,
            decoders,
        }
    }

    /// Windows' own low-memory signal.
    fn low_memory() -> Option<bool> {
        // SAFETY: The notification handle is queried and closed here; the flag is a live local.
        unsafe {
            let handle = CreateMemoryResourceNotification(LowMemoryResourceNotification).ok()?;
            let mut low = BOOL::default();
            let read = QueryMemoryResourceNotification(handle, &mut low);
            let _ = CloseHandle(handle);
            read.ok().map(|()| low.as_bool())
        }
    }

    fn hdr() -> Option<bool> {
        let mut found = None;
        // SAFETY: Owned COM interfaces used on this thread only.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            for adapter in (0..).map_while(|index| factory.EnumAdapters1(index).ok()) {
                for output in (0..).map_while(|index| adapter.EnumOutputs(index).ok()) {
                    let description = output.cast::<IDXGIOutput6>().ok()?.GetDesc1().ok()?;
                    let on = description.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
                    if found.is_some_and(|other| other != on) {
                        return None;
                    }
                    found = Some(on);
                }
            }
        }
        found
    }

    /// Windows' version with its real build number, such as 10.0.19045. The documented calls
    /// answer with the version the program declares support for instead.
    pub fn system_version() -> Option<String> {
        use windows::{
            Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
            core::w,
        };
        let mut text = [0u16; 16];
        let mut size = size_of_val(&text) as u32;
        // SAFETY: The buffer is writable and `size` bytes long; longer values are refused.
        unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
                w!("CurrentBuildNumber"),
                RRF_RT_REG_SZ,
                None,
                Some(text.as_mut_ptr().cast()),
                Some(&mut size),
            )
        }
        .ok()
        .ok()?;
        let end = text.iter().position(|c| *c == 0)?;
        let build: u32 = String::from_utf16(&text[..end]).ok()?.parse().ok()?;
        Some(format!("10.0.{build}"))
    }

    pub fn sample() -> Sample {
        let memory = memory();
        let pressure = match (low_memory(), &memory) {
            (Some(true), _) => Some(Pressure::Critical),
            (_, Some(status)) if tight(status.ullAvailPhys, status.ullTotalPhys) => {
                Some(Pressure::Elevated)
            }
            (_, Some(_)) => Some(Pressure::Normal),
            _ => None,
        };
        Sample {
            available_bytes: memory.map(|status| status.ullAvailPhys),
            pressure,
            hdr: hdr(),
        }
    }

    /// Windows signals only once memory is nearly gone, so a tenth left already counts as low.
    fn tight(available: u64, total: u64) -> bool {
        available < total / 10
    }
}

pub use platform::{detect, sample, system_version};
