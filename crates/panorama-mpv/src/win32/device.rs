use crate::gpu_watch::Device;
use windows::Win32::{
    Foundation::HMODULE,
    Graphics::{Direct3D::D3D_DRIVER_TYPE_HARDWARE, Direct3D11::*},
};

/// A device that draws nothing, on the adapter mpv picks: the system's first.
pub(crate) struct WatchedDevice(ID3D11Device);

impl Device for WatchedDevice {
    fn open() -> Option<Self> {
        let mut device = None;
        // SAFETY: The out pointer is a live local. The device is only used by the thread that
        // opens it, as the single-threaded flag requires, and released when it drops.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_SINGLETHREADED
                    | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
        }
        .ok()?;
        device.map(Self)
    }

    fn lost(&self) -> bool {
        // SAFETY: A query on a live device, from the thread that opened it.
        unsafe { self.0.GetDeviceRemovedReason() }.is_err()
    }
}
