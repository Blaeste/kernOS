/// File IRQ → tâche 0 : les octets bruts du clavier et de la souris.
///
/// Les IRQ ne font que déposer. Le décodage, le shell et les fenêtres tournent
/// dans la tâche 0, l'un après l'autre : clavier et souris ne se coupent plus.
use core::ptr::{addr_of, addr_of_mut};


const CAP: usize = 1024;


/// Ajouté à un octet qui vient de la souris (sinon : clavier).
pub const MOUSE: u16 = 0x100;

static mut QUEUE:   [u16; CAP] = [0; CAP];
static mut HEAD:    usize = 0;              // écrit par les IRQ seulement
static mut TAIL:    usize = 0;              // écrit par la tâche 0 seulement


/// Dépose un octet (depuis une IRQ, IF=0). Perdu si la file est pleine.
pub fn push(event: u16) {
    unsafe {
        let head = HEAD;
        let next = (head + 1) % CAP;
        if next == addr_of!(TAIL).read_volatile() { return; }

        addr_of_mut!(QUEUE[head]).write_volatile(event);
        addr_of_mut!(HEAD).write_volatile(next);              // en dernier : publie l'octet
    }
}

/// Retire le prochain octet (depuis la tâche 0).
pub fn pop() -> Option<u16> {
    unsafe {
        let tail = TAIL;
        if tail == addr_of!(HEAD).read_volatile() { return None; }

        let event = addr_of!(QUEUE[tail]).read_volatile();
        addr_of_mut!(TAIL).write_volatile((tail + 1) % CAP);
        Some(event)
    }
}