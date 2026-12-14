use std::io;

pub fn bind_to_last_cpu() -> io::Result<Option<usize>> {
    // Let Windows schedule the main thread across the process CPU set. A fixed
    // logical CPU can serialize chart work with other activity on that CPU.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        linux::bind().map(Some)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    Ok(None)
}

pub fn with_worker_affinity<T>(f: impl FnOnce() -> T) -> T {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let _restore = linux::allow_workers();
    f()
}

pub fn spawn_worker<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> std::thread::JoinHandle<T> {
    with_worker_affinity(|| std::thread::spawn(f))
}

pub fn worker_thread_start() -> impl Fn() + Send + Sync + 'static {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let allowed = linux::worker_mask();
    move || {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        if let Some(allowed) = &allowed {
            let _ = allowed.restore_current();
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod linux {
    use super::io;
    use miniquad::native::thread_affinity::{Cpu, CpuAffinity};
    use std::cell::Cell;

    #[derive(Clone, Copy)]
    struct Binding {
        allowed: CpuAffinity,
        pinned: Cpu,
    }

    thread_local! {
        static BINDING: Cell<Option<Binding>> = const { Cell::new(None) };
    }

    pub(super) fn bind() -> io::Result<usize> {
        if let Some(binding) = BINDING.get() {
            return Ok(binding.pinned.logical_index());
        }
        let allowed = CpuAffinity::current()?;
        let pinned = allowed
            .cpu_from_end(0)
            .ok_or_else(|| io::Error::other("current thread has no available logical CPU"))?;
        pinned.pin_current()?;
        BINDING.set(Some(Binding { allowed, pinned }));
        Ok(pinned.logical_index())
    }

    pub(super) fn worker_mask() -> Option<CpuAffinity> {
        BINDING.get().map(|binding| binding.allowed).or_else(|| CpuAffinity::current().ok())
    }

    pub(super) struct RestoreBinding(Binding);

    impl Drop for RestoreBinding {
        fn drop(&mut self) {
            if self.0.pinned.pin_current().is_ok() {
                BINDING.set(Some(self.0));
            }
        }
    }

    pub(super) fn allow_workers() -> Option<RestoreBinding> {
        let binding = BINDING.with(|binding| binding.take())?;
        if binding.allowed.restore_current().is_err() {
            BINDING.set(Some(binding));
            return None;
        }
        Some(RestoreBinding(binding))
    }
}
