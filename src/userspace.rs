use core::ptr::{addr_of, addr_of_mut};

use crate::mem::user::STACK_BASE;

// Pile ring 3 — même contrainte que KERNEL_INT_STACK : align(16) requis.
#[repr(align(16))]
struct UserStack([u8; 8192]);
static mut USER_STACK: UserStack = UserStack([0; 8192]);

static MSG: [u8; 14] = *b"Hello ring 3!\n";

/// Tache userspace - s'execute en ring 3
/// Appelle int 0x80 pour ecrire, puis exit
unsafe extern "C" fn user_task() {
    unsafe {
        core::arch::asm!(
            "mov rax, 0",
            "mov rdi, 1",
            "lea rsi, [{msg}]",
            "mov rdx, 14",
            "int 0x80",
            "mov rax, 1",
            "xor rdi, rdi",
            "int 0x80",
            msg = sym MSG,
            options(nostack)
        );
    }
}


/// Lance la tache userspace (ring3, code kernel identity-mappé)
pub fn spawn_user() {
    unsafe {
        let stack_top = addr_of_mut!(USER_STACK.0) as u64 + 8192;
        let entry = user_task as *const () as u64;
        // user_task vit dans le kernel, que le ring 3 ne peut plus lire : cette
        // tâche DOIT finir en page fault. C'est notre test d'isolation.
        // CR3 du kernel explicite : read_cr3() rendrait celui du process interrompu.
        let cr3 = (*addr_of!(crate::task::scheduler::TASKS))[0].cr3;
        crate::task::scheduler::spawn_ring3(entry, stack_top, cr3);
    }
}

/// ELF hello embarqué (strippé ~18 Ko) - sert au 'run' sans argument et à 'install'.
pub static HELLO_ELF: &[u8] = include_bytes!(
    "../user/hello/target/x86_64-unknown-none/debug/hello"
);

/// Charge un ELF dans un espace d'adressage neuf et le lance en ring 3.
/// En cas d'échec, tout ce qui a été alloué est rendu.
fn launch(bytes: &[u8]) -> Result<u64, &'static str> {

    // 1. Crée un espace d'adressage isolé pour ce processus
    let cr3 = crate::mem::paging::new_cr3();

    // Dans une closure, `?` et `return` sortent de la closure, pas de launch() :
    // on passe donc toujours par le free_cr3 en dessous.
    let result = (|| {
        // 2. Charge l'ELF dans cet espace (pas dans le CR3 kernel)
        let entry = crate::elf::load(bytes, cr3).ok_or("ELF invalide")?;

        // 3. Alloue et mappe la pile, à zéro (sinon on y lit celle du process précédent)
        let stack = crate::mem::frame::alloc().ok_or("plus de memoire")?;
        crate::mem::paging::zero_frame(stack);
        crate::mem::paging::map_user_at(cr3, STACK_BASE, stack);

        // 4. Lance en ring 3
        if !crate::task::scheduler::spawn_ring3(entry, STACK_BASE + 4096, cr3) {
            return Err("plus de slots");
        }
        Ok(entry)
    })();

    if result.is_err() { crate::mem::paging::free_cr3(cr3); }
    result
}

/// Charge et lance le binaire ELF hello embarqué user/hello en ring 3 avec CR3 isolé.
pub fn spawn_elf() {
    
    match launch(HELLO_ELF) {
        Ok(entry)   => crate::println!("run: ELF lance, entry=0x{:x}", entry),
        Err(e)      => crate::println!("run: {}", e),
    }
}

/// Lit un ELF depuis KFS par son nom, le charge dans un CR3 isolé et le lance.
pub fn spawn_elf_from_kfs(name: &[u8]) {

    // Buffer de chargement 64 Ko (= taille max d'un fichier KFS).
    // En static mut (BSS) et non sur la pile : la pile kernel ne fait que 16 Ko.
    static mut LOAD_BUF: [u8; 65536] = [0; 65536];
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(LOAD_BUF) };

    let n = crate::fs::kfs::read(name, buf);
    if n == 0 {

        crate::println!("run: fichier introuvable");
        return;
    }

    match launch(&buf[..n]) {
        Ok(entry) => crate::println!("run: '{}' lance ({} o), entry=0x{:x}", crate::klib::string::to_str(name), n, entry),
        Err(e)    => crate::println!("run: {}", e),
    }
}

/// Copie l'ELF hello embarqué dans KFS sous le nom donné.
pub fn install_hello(name: &[u8]) {

    if crate::fs::kfs::create(name, HELLO_ELF) {

        crate::println!("install: '{}' ecrit ({} octets)", crate::klib::string::to_str(name), HELLO_ELF.len());
    } else {

        crate::println!("install: echec (disque plein ?)");
    }
}