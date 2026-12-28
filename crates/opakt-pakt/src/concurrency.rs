//! Device-aware concurrency planning on top of `pakt_engine::tuning`.
//!
//! The host (`opakt-pakt`) builds a conservative [`DeviceProfile`] from real
//! runtime observations (logical CPUs, currently available RAM, drive media /
//! bus type where supported) and delegates slot/route decisions to Pakt 1.0.1's
//! pure planner. `PackOptions` are never silently rewritten here.
//!
//! Memory figures in this module are Pakt's *scheduler accounting* values
//! (task reserves and window budgets), NOT process RSS.

use pakt_engine::tuning::{
    plan_execution, DeviceProfile, ExecutionPolicy, ExecutionRoute, PlanReason, StorageClass,
    WorkloadHint,
};
use pakt_engine::{ReadOptions, WriteOptions};
use std::path::Path;

/// Coarse concurrency policy mode exposed to Opakt callers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConcurrencyModeKind {
    /// Use Pakt's `plan_execution` Auto policy with host-observed device profile.
    #[default]
    Auto,
    /// Force sequential execution (`threads = 1`).
    Off,
    /// Request a fixed upper bound on worker threads (`threads` field).
    Fixed,
}

/// Optional storage class override. `Auto` probes the target drive read-only
/// and falls back to `Unknown` when detection is unsupported or denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StorageClassHint {
    #[default]
    Auto,
    Unknown,
    Hdd,
    SataSsd,
    Nvme,
    Removable,
    Network,
}

impl StorageClassHint {
    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "auto" => Some(Self::Auto),
            "unknown" => Some(Self::Unknown),
            "hdd" => Some(Self::Hdd),
            "sata-ssd" => Some(Self::SataSsd),
            "nvme" => Some(Self::Nvme),
            "removable" => Some(Self::Removable),
            "network" => Some(Self::Network),
            _ => None,
        }
    }
}

/// Host-level concurrency request shared by pack/verify/extract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConcurrencyPolicy {
    pub mode: ConcurrencyModeKind,
    /// Only used when `mode == Fixed`. Valid range is 1..=64.
    pub threads: usize,
    pub storage_hint: StorageClassHint,
}

impl Default for ConcurrencyPolicy {
    fn default() -> Self {
        Self {
            mode: ConcurrencyModeKind::Auto,
            threads: 4,
            storage_hint: StorageClassHint::Auto,
        }
    }
}

impl ConcurrencyPolicy {
    pub const MAX_THREADS: usize = 64;

    pub fn is_valid(&self) -> bool {
        match self.mode {
            ConcurrencyModeKind::Auto | ConcurrencyModeKind::Off => true,
            ConcurrencyModeKind::Fixed => (1..=Self::MAX_THREADS).contains(&self.threads),
        }
    }

    pub fn mode_label(self) -> &'static str {
        match self.mode {
            ConcurrencyModeKind::Auto => "auto",
            ConcurrencyModeKind::Off => "off",
            ConcurrencyModeKind::Fixed => "fixed",
        }
    }

    fn as_execution_policy(self) -> ExecutionPolicy {
        match self.mode {
            ConcurrencyModeKind::Auto => ExecutionPolicy::auto(),
            ConcurrencyModeKind::Off => ExecutionPolicy::off(),
            ConcurrencyModeKind::Fixed => ExecutionPolicy::fixed(self.threads.max(1)),
        }
    }
}

/// Runtime execution-report summary (only pack and verify produce this).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActualExecutionInfo {
    pub route_label: &'static str,
    pub planned_slots: usize,
    pub completed_tasks: u64,
    pub peak_in_flight_slots: usize,
    pub peak_reserved_kib: u64,
    pub planned_peak_reserved_kib: u64,
    pub within_planned_peak: bool,
}

/// Combined plan + optional actual execution summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionSummary {
    pub operation: &'static str,
    pub mode_label: &'static str,
    pub storage_class_label: &'static str,
    /// `true` when the storage class came from automatic OS probing.
    pub storage_auto_detected: bool,
    /// Threads value actually passed to the engine in ReadOptions/WriteOptions.
    pub threads: usize,
    pub planned_route: &'static str,
    pub planned_slots: usize,
    pub task_reserve_kib: u64,
    pub window_budget_kib: u64,
    pub reason_code: &'static str,
    pub explain: String,
    pub actual: Option<ActualExecutionInfo>,
}

/// A planned execution paired with the exact options to pass to the engine.
pub struct PlannedTask {
    pub write: WriteOptions,
    pub read: ReadOptions,
    pub summary: ExecutionSummary,
}

/// Error returned when an explicit concurrency policy or planner rejects the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConcurrencyPlanError;

impl std::fmt::Display for ConcurrencyPlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("concurrency policy or planner rejected the request")
    }
}

impl std::error::Error for ConcurrencyPlanError {}

/// Run Pakt's pure planner on a host-observed profile and wrap its result.
pub fn plan_for_hint(
    operation_label: &'static str,
    policy: ConcurrencyPolicy,
    hint: &WorkloadHint,
    reference_path: Option<&Path>,
) -> Result<PlannedTask, ConcurrencyPlanError> {
    if !policy.is_valid() {
        return Err(ConcurrencyPlanError);
    }
    let (device, storage_class_label, storage_auto_detected) =
        build_device_profile(policy.storage_hint, reference_path);
    let plan = plan_execution(&device, hint, &policy.as_execution_policy())
        .map_err(|_| ConcurrencyPlanError)?;

    let write = if plan.multithreading() {
        plan.write()
    } else {
        WriteOptions::sequential()
    };
    let read = if plan.multithreading() {
        plan.read()
    } else {
        ReadOptions::sequential()
    };
    let effective_threads = match operation_label {
        "pack" => write.threads(),
        _ => read.threads,
    };
    let planned_slots = if plan.multithreading() {
        plan.planned_slots().max(1)
    } else {
        1
    };

    Ok(PlannedTask {
        write,
        read,
        summary: ExecutionSummary {
            operation: operation_label,
            mode_label: policy.mode_label(),
            storage_class_label,
            storage_auto_detected,
            threads: effective_threads,
            planned_route: route_label(plan.route()),
            planned_slots,
            task_reserve_kib: plan.task_reserve_kib(),
            window_budget_kib: plan.window_budget_kib(),
            reason_code: reason_code(plan.reason()),
            explain: plan.explain(),
            actual: None,
        },
    })
}

/// Fill `summary.actual` from a Pakt `ExecutionReport` (pack/verify only).
pub fn with_actual_report(
    mut summary: ExecutionSummary,
    report: Option<pakt_engine::ExecutionReport>,
) -> ExecutionSummary {
    if let Some(report) = report {
        summary.actual = Some(ActualExecutionInfo {
            route_label: route_label(report.route()),
            planned_slots: report.planned_slots(),
            completed_tasks: report.completed_tasks(),
            peak_in_flight_slots: report.peak_in_flight_slots(),
            peak_reserved_kib: report.peak_reserved_kib(),
            planned_peak_reserved_kib: report.planned_peak_reserved_kib(),
            within_planned_peak: report.within_planned_peak(),
        });
    }
    summary
}

pub fn route_label(route: ExecutionRoute) -> &'static str {
    match route {
        ExecutionRoute::Sequential => "sequential",
        ExecutionRoute::FrameParallel { .. } => "frame-parallel",
        ExecutionRoute::StoreSealParallel { .. } => "store-seal-parallel",
        ExecutionRoute::ReadBrickParallel { .. } => "read-brick-parallel",
        ExecutionRoute::ReadFrameParallel { .. } => "read-frame-parallel",
        _ => "other",
    }
}

pub fn reason_code(reason: PlanReason) -> &'static str {
    match reason {
        PlanReason::Enabled { .. } => "enabled",
        PlanReason::DisabledByPolicy => "policy",
        PlanReason::DisabledByPowerOrThermal => "power-thermal",
        PlanReason::DisabledByCpu => "cpu",
        PlanReason::DisabledByMemory => "memory",
        PlanReason::DisabledByWorkloadSize => "workload-size",
        PlanReason::DisabledBySingleTask => "single-task",
        PlanReason::DisabledByStorePack => "store-pack",
        PlanReason::DisabledByStorage => "storage",
        _ => "other",
    }
}

fn build_device_profile(
    hint: StorageClassHint,
    reference_path: Option<&Path>,
) -> (DeviceProfile, &'static str, bool) {
    let mut device = DeviceProfile::basic().with_reserve_cores(1);
    if let Some(avail) = host_memory::available_memory_bytes() {
        device = device.with_available_memory(avail);
    }

    let (class, label, auto_detected) = match hint {
        StorageClassHint::Auto => host_storage::detect(reference_path),
        StorageClassHint::Unknown => (StorageClass::Unknown, "unknown", false),
        StorageClassHint::Hdd => (StorageClass::Hdd, "hdd", false),
        StorageClassHint::SataSsd => (StorageClass::SataSsd, "sata-ssd", false),
        StorageClassHint::Nvme => (StorageClass::Nvme, "nvme", false),
        StorageClassHint::Removable => (StorageClass::Removable, "removable", false),
        StorageClassHint::Network => (StorageClass::Network, "network", false),
    };
    (device.with_storage_class(class), label, auto_detected)
}

#[cfg(windows)]
mod host_memory {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    pub fn available_memory_bytes() -> Option<u64> {
        // SAFETY: `status` is zero-initialized with correct dwLength and we pass a valid pointer.
        unsafe {
            let mut status: MEMORYSTATUSEX = std::mem::zeroed();
            status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut status) != 0 && status.ullAvailPhys > 0 {
                Some(status.ullAvailPhys)
            } else {
                None
            }
        }
    }
}

#[cfg(not(windows))]
mod host_memory {
    pub fn available_memory_bytes() -> Option<u64> {
        None
    }
}

#[cfg(windows)]
mod host_storage {
    use pakt_engine::tuning::StorageClass;
    use std::path::{Component, Path, PathBuf};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        BusTypeNvme, BusTypeUsb, CreateFileW, GetDriveTypeW, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Ioctl::{
        PropertyStandardQuery, StorageDeviceProperty, StorageDeviceSeekPenaltyProperty,
        DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR,
        STORAGE_PROPERTY_QUERY,
    };
    use windows_sys::Win32::System::WindowsProgramming::{
        DRIVE_FIXED, DRIVE_REMOTE, DRIVE_REMOVABLE,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    struct VolumeHandle(HANDLE);

    impl Drop for VolumeHandle {
        fn drop(&mut self) {
            // SAFETY: owned handle obtained from CreateFileW, closed exactly once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    fn wide_null(s: &std::ffi::OsStr) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        let mut wide: Vec<u16> = s.encode_wide().collect();
        if !wide.ends_with(&[u16::from(b'\\')]) {
            wide.push(u16::from(b'\\'));
        }
        wide.push(0);
        wide
    }

    /// Extract a root path such as `C:\` for a file or directory path.
    fn root_path_wide(reference: &Path) -> Option<Vec<u16>> {
        let abs = std::path::absolute(reference).ok()?;
        let first = abs.components().next()?;
        match first {
            Component::Prefix(prefix) => {
                let mut wide: Vec<u16> = {
                    use std::os::windows::ffi::OsStrExt;
                    prefix.as_os_str().encode_wide().collect()
                };
                if !wide.ends_with(&[u16::from(b'\\')]) {
                    wide.push(u16::from(b'\\'));
                }
                wide.push(0);
                Some(wide)
            }
            Component::RootDir => {
                let root: PathBuf = first.as_os_str().into();
                Some(wide_null(root.as_os_str()))
            }
            _ => None,
        }
    }

    /// Query IOCTL_STORAGE_QUERY_PROPERTY with metadata-only volume handle
    /// access (`dwDesiredAccess = 0`, no admin rights required on local volumes).
    fn query_property_bytes(handle: HANDLE, property_id: i32, buf_size: usize) -> Option<Vec<u8>> {
        let mut query = STORAGE_PROPERTY_QUERY {
            PropertyId: property_id,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        let mut out = vec![0u8; buf_size];
        let mut returned: u32 = 0;
        // SAFETY: buffers are valid and sized for the duration of the call; synchronous handle.
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_QUERY_PROPERTY,
                (&mut query as *mut STORAGE_PROPERTY_QUERY).cast(),
                std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                out.as_mut_ptr().cast(),
                out.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || returned as usize > out.len() {
            return None;
        }
        out.truncate(returned as usize);
        Some(out)
    }

    pub fn detect(reference_path: Option<&Path>) -> (StorageClass, &'static str, bool) {
        let Some(reference) = reference_path else {
            return (StorageClass::Unknown, "unknown", false);
        };
        let Some(root_wide) = root_path_wide(reference) else {
            return (StorageClass::Unknown, "unknown", false);
        };

        // SAFETY: root_wide is null-terminated and alive during call.
        let drive_type = unsafe { GetDriveTypeW(root_wide.as_ptr()) };
        if drive_type == DRIVE_REMOTE {
            return (StorageClass::Network, "network", true);
        }
        if drive_type == DRIVE_REMOVABLE {
            return (StorageClass::Removable, "removable", true);
        }
        if drive_type != DRIVE_FIXED {
            return (StorageClass::Unknown, "unknown", false);
        }

        // Build \\.\C: device path for metadata-only query.
        let mut vol_wide: Vec<u16> = vec![
            u16::from(b'\\'),
            u16::from(b'\\'),
            u16::from(b'.'),
            u16::from(b'\\'),
        ];
        vol_wide.extend_from_slice(&root_wide[..2]);
        vol_wide.push(0);

        // SAFETY: null security attributes / template handle are documented for volume handles.
        let raw_handle = unsafe {
            CreateFileW(
                vol_wide.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if raw_handle.is_null() || raw_handle == INVALID_HANDLE_VALUE {
            return (StorageClass::Unknown, "unknown", false);
        }
        let handle = VolumeHandle(raw_handle);

        let mut bus_type: i32 = 0;
        if let Some(desc) = query_property_bytes(handle.0, StorageDeviceProperty, 1024) {
            let offset = std::mem::offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType);
            if desc.len() >= offset + std::mem::size_of::<i32>() {
                // SAFETY: bounds checked; BusType is a 4-byte C enum (i32).
                bus_type = unsafe { std::ptr::read_unaligned(desc.as_ptr().add(offset).cast()) };
            }
        }

        if bus_type == BusTypeUsb {
            return (StorageClass::Removable, "removable", true);
        }

        let seeks =
            query_property_bytes(handle.0, StorageDeviceSeekPenaltyProperty, 64).and_then(|out| {
                let offset =
                    std::mem::offset_of!(DEVICE_SEEK_PENALTY_DESCRIPTOR, IncursSeekPenalty);
                if out.len() > offset {
                    // SAFETY: bounds checked; BOOLEAN is a single byte.
                    Some(unsafe { std::ptr::read(out.as_ptr().add(offset)) != 0 })
                } else {
                    None
                }
            });

        match seeks {
            Some(true) => (StorageClass::Hdd, "hdd", true),
            Some(false) if bus_type == BusTypeNvme => (StorageClass::Nvme, "nvme", true),
            Some(false) => (StorageClass::SataSsd, "sata-ssd", true),
            None => (StorageClass::Unknown, "unknown", false),
        }
    }
}

#[cfg(not(windows))]
mod host_storage {
    use pakt_engine::tuning::StorageClass;
    use std::path::Path;

    pub fn detect(_reference_path: Option<&Path>) -> (StorageClass, &'static str, bool) {
        (StorageClass::Unknown, "unknown", false)
    }
}
