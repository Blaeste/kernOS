use core::sync::atomic::{AtomicBool, Ordering};

/// Exécute `f` interruptions coupées, puis restaure l'état précédent.
pub fn without_irq<R>(f: impl FnOnce() -> R) -> R {
    let flags: u64;
    unsafe { core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags); }
    let r = f();
    if flags & (1 << 9) != 0 { unsafe { core::arch::asm!("sti", options(nostack)); } }
    r
}

/// Spinlock simple basé sur un AtomicBool.
///
/// lock() coupe les interruptions, prend le verrou et retourne l'état de IF
/// AVANT l'appel. unlock() restaure cet état au lieu de faire un `sti`
/// systématique : un println! dans un handler d'IRQ (IF=0 à l'entrée) ne doit
/// pas réactiver les interruptions au milieu du handler.
pub struct SpinLock {
    locked: AtomicBool,
}

impl SpinLock {
    pub const fn new() -> Self {
        SpinLock { locked: AtomicBool::new(false) }
    }

    /// Acquiert le verrou. Retourne true si les interruptions étaient actives.
    pub fn lock(&self) -> bool {
        let flags: u64;
        // Pas de options(nostack) : pushfq écrit sur la pile.
        unsafe { core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags); }
        while self.locked.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            core::hint::spin_loop();
        }
        flags & (1 << 9) != 0   // bit 9 = IF
    }

    /// Libère le verrou et restaure l'état des interruptions rendu par lock().
    pub fn unlock(&self, irq_was_on: bool) {
        self.locked.store(false, Ordering::Release);
        if irq_was_on {
            unsafe { core::arch::asm!("sti", options(nostack)); }
        }
    }

    /// Libère le verrou sans toucher aux interruptions (handlers d'exception)
    pub fn force_unlock(&self) {
        self.locked.store(false, Ordering::Release);
    }

    /// Execute une closure sosu verrou et retourne le résultat
    pub fn with<R>(&self, f: impl FnOnce() -> R) -> R {
        let irq = self.lock();
        let r = f();
        self.unlock(irq);
        r
    }
}