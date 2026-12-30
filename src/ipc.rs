/*
    ══════════════════════════════════════════════════════════
    IPC — Inter-Process Communication (Phase F)
    ══════════════════════════════════════════════════════════

    PIPE — canal de communication unidirectionnel
    ─────────────────────────────────────────────
    Un pipe connecte un writer fd à un reader fd via un buffer
    circulaire de 256 octets résidant dans le kernel.

      writer fd  →  [data: 256 o, write_pos]
                           ↓
      reader fd  ←  [data: 256 o, read_pos]

    Non-bloquant : si le buffer est vide, read renvoie 0.
    Le slot est rendu quand les DEUX extrémités sont fermées.

    UTILISATION DEPUIS USER
    ───────────────────────
      let (fd_r, fd_w) = pipe();     // crée le pipe
      write(fd_w, b"hello");         // écrit dans le pipe
      let n = read(fd_r, &mut buf);  // lit depuis le pipe
      close(fd_w);
      close(fd_r);

    TYPES DE FD
    ───────────
    FileDesc.kind discrimine le type de ressource dans la fd table :
*/

use core::ptr::{addr_of, addr_of_mut};

use crate::klib::sync::SpinLock;
use crate::task::scheduler::FileDesc;


// ── Types de fd ───────────────────────────────────────────────────────────

/// fd pointant ver sun fichier KFS (comportement par défault).
pub const FD_KFS:           u8 = 0;

/// fd = extrémité lecture d'un pipe. FileDesc.pos = index dans PIPES.
pub const FD_PIPE_READ:     u8 = 1;

/// fd = extrémité écriture d'un piep. FileDesc.pos = index dans PIPES.
pub const FD_PIPE_WRITE:    u8 = 2;


// ── Structure Pipe ────────────────────────────────────────────────────────

/// Taille du buffer circulaire d'un pipe.
const PIPE_BUF:             usize = 256;

/// Nombre max de pipes simultanés dans le kernel.
pub const MAX_PIPES:        usize = 4;

pub struct Pipe {

    pub data:       [u8; PIPE_BUF],
    pub read_pos:   usize,
    pub write_pos:  usize,
    pub len:        usize,                  // octets disponibles en lecture
    pub writers:    u8,                     // fd write encore ouverts (0 = EOF côté reader)
    pub readers:    u8,                     // fd read encore ouverts
    pub active:     bool,
}

/// Deux process peuvent appeler pipe() en même temps : sans verrou, le timer peut
/// tomber entre « ce slot est libre » et « je le prends », et le donner aux deux.
static PIPE_LOCK: SpinLock = SpinLock::new();

pub static mut PIPES: [Pipe; MAX_PIPES] = [const { Pipe {

    data:           [0; PIPE_BUF],
    read_pos:       0,
    write_pos:      0,
    len:            0,
    writers:        0,
    readers:        0,
    active:         false,
} }; MAX_PIPES];


// ── Helpers kernel ────────────────────────────────────────────────────────

/// Aloue un slot pipe libre. Retourne l'index ou usize::MAX si table pleine.
pub fn alloc_pipe() -> usize {

    PIPE_LOCK.with(|| unsafe {
        for i in 0..MAX_PIPES {

            if !(*addr_of!(PIPES))[i].active {

                (*addr_of_mut!(PIPES))[i] = Pipe {
                    data:       [0; PIPE_BUF],
                    read_pos:   0,
                    write_pos:  0,
                    len:        0,
                    writers:    1,
                    readers:    1,
                    active:     true,
                };
                return i;
            }
        }
        usize::MAX
    })
}

/// Ecrit 'data' dans le pipe. Retourne les octets écrits (0 si buffer plein).
pub fn pipe_write(idx: usize, data: &[u8]) -> usize {

    unsafe {
        let p = &mut (*addr_of_mut!(PIPES))[idx];
        if p.readers == 0 { return 0; }     // plus personne pour lire

        let mut n = 0usize;

        for &b in data {

            if p.len >= PIPE_BUF { break; }

            p.data[p.write_pos] = b;
            p.write_pos = (p.write_pos + 1) % PIPE_BUF;
            p.len += 1;
            n += 1;
        }
        n
    }
}

/// Lit jusqu'à 'out.len()' octets depuis le pipe. Non_bloquant (0 si vide).
pub fn pipe_read(idx: usize, out: &mut [u8]) -> usize {

    unsafe {
        let p = &mut (*addr_of_mut!(PIPES))[idx];
        if !p.active || p.len == 0 { return 0; }

        let mut n = 0usize;

        while n < out.len() && p.len > 0 {

            out[n] = p.data[p.read_pos];
            p.read_pos = (p.read_pos + 1) % PIPE_BUF;
            p.len -= 1;
            n += 1;
        }
        n
    }
}

/// Ferme un fd quel que soit son type. Utilisé par close() ET à la mort du
/// process : c'est le seul endroit qui rend les pipes.
///
/// Le slot n'est libéré que quand les DEUX extrémités sont fermées. Sinon un
/// fd resté ouvert pointerait sur un slot recyclé, donc sur le pipe d'un
/// autre process (et les données pas encore lues seraient perdues).
pub fn close_fd(fd: &mut FileDesc) {

    if fd.active && fd.kind != FD_KFS {

        PIPE_LOCK.with(|| unsafe {
            let p = &mut (*addr_of_mut!(PIPES))[fd.pos];
            if fd.kind == FD_PIPE_WRITE { p.writers -= 1; } else { p.readers -= 1; }
            if p.writers == 0 && p.readers == 0 { p.active = false; }
        });
    }
    fd.active = false;
}