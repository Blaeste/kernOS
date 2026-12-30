/*
    ══════════════════════════════════════════════════════════
    POINTEURS USER — validation des adresses venues du ring 3
    ══════════════════════════════════════════════════════════

    POURQUOI ?
    Un syscall s'exécute en ring 0 : le bit USER des pages ne protège plus rien.
    Sans contrôle, read(fd, 0x100000, n) écrase le kernel à la place du process.

    COMMENT ?
    Avant de toucher la mémoire, on vérifie que chaque page de [ptr, ptr+len)
    est dans la zone user et mappée USER (+ WRITABLE si on va y écrire).
    Un process n'a qu'un thread : son mapping ne change pas entre-temps.

    CE MODULE EXPOSE :
    - slice(ptr, len)     → Option<&[u8]>      le kernel va LIRE
    - slice_mut(ptr, len) → Option<&mut [u8]>  le kernel va ÉCRIRE
*/


use crate::mem::paging;


/// Zone user = PDPT[1], propre à chaque process (voir paging::new_cr3).
pub const USER_START:   u64 = 0x4000_0000;
pub const USER_END:     u64 = 0x8000_0000;

/// Pile user : 1 page (PDPT[1] → PD[1]). L'ELF doit tenir entièrement en dessous.
pub const STACK_BASE:   u64 = 0x4020_0000;

fn is_valid(ptr: u64, len: u64, write: bool) -> bool {

    // checked_add : ptr + len peut déborder et retomber dans la zone autorisée
    let Some(end) = ptr.checked_add(len) else { return false; };
    if ptr < USER_START || end > USER_END { return false; }

    let cr3 = paging::read_cr3();
    let mut page = ptr & !0xFFF;
    while page < end {
        if !paging::is_user_page(cr3, page, write) { return false; }
        page += 4096;
    }
    true
}


/// Tampon user que le kernel va lire. None si une seule page est invalide.
pub fn slice<'a>(ptr: u64, len: u64) -> Option<&'a [u8]> {
    if len == 0 { return Some(&[]); }   // ptr peut être NULL ici : on n'y touche pas
    if !is_valid(ptr, len, false) { return None; }
    Some(unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) })
}

/// Tampon user que le kernel va remplir. None si une seule page est invalide.
pub fn slice_mut<'a>(ptr: u64, len: u64) -> Option<&'a mut [u8]> {
    if len == 0 { return Some(&mut[]); }   // ptr peut être NULL ici : on n'y touche pas
    if !is_valid(ptr, len, true) { return None; }
    Some(unsafe { core::slice::from_raw_parts_mut(ptr as *mut u8, len as usize) })
}