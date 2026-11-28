//! macOS resource measurements through sysctl and Mach host statistics.

use std::ffi::CStr;
use std::mem::MaybeUninit;
use std::path::Path;
use std::ptr;

use mach2::kern_return::KERN_SUCCESS;
use mach2::mach_init::mach_host_self;
use mach2::mach_port::mach_port_deallocate;
use mach2::port::{MACH_PORT_NULL, mach_port_t};
use mach2::traps::mach_task_self;
use mach2::vm_page_size::vm_kernel_page_size;
use runner_core::protocol::stats::StatsSource;

use crate::platform::{CpuCounter, DiskBlocks, Machine, Platform, statvfs};

pub(super) struct MacOs;

impl Platform for MacOs {
    fn machine(&self) -> Machine {
        let cores = sysctl_u32(c"hw.logicalcpu").filter(|&count| count != 0);
        let memory_limit = sysctl_u64(c"hw.memsize");
        let host = HostPort::open();
        let cpu = cores.and_then(|count| host.as_ref()?.cpu(count));
        let memory_used =
            memory_limit.and_then(|total| total.checked_sub(host.as_ref()?.available_bytes()?));
        Machine {
            source: StatsSource::Host,
            cpu,
            cpu_limit: cores.map(f64::from),
            memory_used,
            memory_limit,
        }
    }

    fn disk(&self, path: &Path) -> Option<DiskBlocks> {
        statvfs(path)
    }
}

fn sysctl_u32(name: &CStr) -> Option<u32> {
    let mut bytes = [0; 4];
    sysctl(name, &mut bytes)?;
    Some(u32::from_ne_bytes(bytes))
}

fn sysctl_u64(name: &CStr) -> Option<u64> {
    let mut bytes = [0; 8];
    sysctl(name, &mut bytes)?;
    Some(u64::from_ne_bytes(bytes))
}

fn sysctl(name: &CStr, bytes: &mut [u8]) -> Option<()> {
    let mut size = bytes.len();
    // SAFETY: The name is NUL-terminated and both output pointers are writable
    // for the duration of the call. The buffer has the capacity passed in size.
    let status = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            bytes.as_mut_ptr().cast(),
            &mut size,
            ptr::null_mut(),
            0,
        )
    };
    (status == 0 && bytes.len() == size).then_some(())
}

struct HostPort(mach_port_t);

impl HostPort {
    fn open() -> Option<Self> {
        // SAFETY: The call takes no arguments and returns a send right for this host.
        let port = unsafe { mach_host_self() };
        (port != MACH_PORT_NULL).then(|| Self(port))
    }

    fn cpu(&self, cores: u32) -> Option<CpuCounter> {
        let mut value = MaybeUninit::<libc::host_cpu_load_info>::uninit();
        let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
        // SAFETY: The port holds a live send right. The out buffer has the size
        // and alignment that HOST_CPU_LOAD_INFO requires for count integers.
        let status = unsafe {
            libc::host_statistics(
                self.0,
                libc::HOST_CPU_LOAD_INFO,
                value.as_mut_ptr().cast(),
                &mut count,
            )
        };
        if status != KERN_SUCCESS || count != libc::HOST_CPU_LOAD_INFO_COUNT {
            return None;
        }
        // SAFETY: A successful call with the expected count initialized every tick.
        let ticks = unsafe { value.assume_init() }.cpu_ticks.map(u64::from);
        let total = ticks.into_iter().sum::<u64>();
        let busy = total - ticks[libc::CPU_STATE_IDLE as usize];
        Some(CpuCounter::Host {
            busy,
            total,
            cores: u64::from(cores),
        })
    }

    fn available_bytes(&self) -> Option<u64> {
        let mut value = MaybeUninit::<libc::vm_statistics64>::zeroed();
        let mut count = libc::HOST_VM_INFO64_COUNT;
        // SAFETY: The live host port gives read access to VM counters. The
        // buffer has the size and alignment required for the requested count.
        let status = unsafe {
            libc::host_statistics64(
                self.0,
                libc::HOST_VM_INFO64,
                value.as_mut_ptr().cast(),
                &mut count,
            )
        };
        if status != KERN_SUCCESS || count < 3 {
            return None;
        }
        // SAFETY: The buffer was zero-initialized and contains only integers.
        let pages = unsafe { value.assume_init() };
        // SAFETY: libSystem initializes this kernel page size before main.
        let page_size = unsafe { vm_kernel_page_size } as u64;
        if page_size == 0 {
            return None;
        }
        // The free count already includes speculative pages.
        let available = u64::from(pages.free_count) + u64::from(pages.inactive_count);
        available.checked_mul(page_size)
    }
}

impl Drop for HostPort {
    fn drop(&mut self) {
        // SAFETY: This object owns one send right in the calling task.
        unsafe { mach_port_deallocate(mach_task_self(), self.0) };
    }
}
