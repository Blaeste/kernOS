/*
    #![no_std]
    Le #! veut dire : "ceci s'applique à tout le fichier".
    no_std dit à Rust : n'inclus pas la bibliothèque standard (std).
    Pourquoi ? Parce que std utilise des fonctions de l'OS (mémoire, fichiers, threads...). Mais nous sommes l'OS — personne ne peut nous aider.
    On garde uniquement core : les types de base (nombres, slices...) qui ne dépendent de rien.

    #![no_main]
    Normalement, Rust s'attend à une fonction fn main(). Mais ce main est appelé par le runtime de l'OS (qui prépare la pile, les arguments...).
    On n'a pas d'OS pour faire ça. Donc on dit : je gère moi-même mon point d'entrée.
*/
#![no_std]
#![no_main]
#![deny(unused_must_use)]


/*
    use core::panic::PanicInfo;
    use = importer quelque chose pour pouvoir l'utiliser.
    core = la mini-bibliothèque disponible sans OS.
    PanicInfo = un type qui décrit une erreur critique (le message, le fichier, la ligne).
    On l'importe car notre fonction panic en a besoin.
*/
use core::panic::PanicInfo;
use core::ptr::{addr_of_mut, addr_of};

extern crate alloc;

// Import modules
mod klib;
mod io;
mod drivers;
mod mem;
mod interrupt;
mod multiboot;
mod shell;
mod task;
mod fs;
mod ui;
mod syscall;
mod gdt;
mod userspace;
mod elf;
mod ipc;

#[global_allocator]
static ALLOCATOR: mem::allocator::FreeListAllocator = mem::allocator::FreeListAllocator;

/// Adresse Multiboot2 info — stockée au boot pour utilisation ultérieure (shell, etc.)
pub static mut MULTIBOOT_ADDR: u64 = 0;

/* 
    Macros d'affichage — remplacent std::print!/println! qu'on n'a pas en no_std
    $($arg:tt)* → capture n'importe quels arguments (texte, variables, expressions)
    core::fmt::Write → trait qui donne accès au formatage {} via write!()
    addr_of_mut! → pointeur brut obligatoire en Rust edition 2024 (pas de référence vers static mut)
*/
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => ({
        use core::fmt::Write;
        #[allow(unused_unsafe)]
        crate::io::framebuffer::PRINT_LOCK.with(|| {
            unsafe { 
                if *core::ptr::addr_of!($crate::io::framebuffer::FB_ACTIVE) {
                    write!(&mut *core::ptr::addr_of_mut!($crate::io::framebuffer::FB_WRITER), $($arg)*).unwrap();
                    $crate::io::framebuffer::swap_buffers();
                } else {
                    write!(&mut *core::ptr::addr_of_mut!($crate::io::vga::WRITER), $($arg)*).unwrap() 
                }
            }
        });
    });
}

/*
    println! — comme print! mais ajoute \n à la fin
    format_args! → construit les arguments de formatage sans allocation mémoire
*/
#[macro_export]
macro_rules! println {
    ()              => ($crate::print!("\n"));
    ($($arg:tt)*)   => ($crate::print!("{}\n", format_args!($($arg)*)));
}

/*
    #[panic_handler]
    Un #[...] s'appelle un attribut — c'est une instruction pour le compilateur.
    Celui-ci dit : "la fonction qui suit est mon gestionnaire de panique".
    En no_std, Rust exige qu'on en définisse un, sinon il refuse de compiler.

    fn panic(_info: &PanicInfo) -> !
    _info = le paramètre (le _ dit au compilateur "je sais qu'il existe mais je ne l'utilise pas").
    &PanicInfo = une référence (pointeur sûr) vers les infos de l'erreur.
    -> ! = le type de retour est ! = "cette fonction ne revient jamais". Le ! s'appelle le type "never". Logique : si le kernel panique, on ne peut pas continuer.
*/
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    klib::debug::dbg_ln("!!! PANIC !!!");
    if let Some(loc) = info.location() {
        klib::debug::dbg_str("  at ");
        klib::debug::dbg_str(loc.file());
        klib::debug::dbg_str(":");
        klib::debug::dbg_hex(loc.line() as u64);
        klib::debug::dbg_ln("");
    }
    loop {}
}

// fn task_test() {
//     loop {
//         crate::println!("[TACHE 1] salut !");
//         for _ in 0..10_000_000 { core::hint::spin_loop(); } //  CPU attends un peu sans rien faire. boucle de temporisation
//     }
// }

// fn task_test2() {
//     loop {
//         crate::println!("[TACHE 2] salut !");
//         for _ in 0..10_000_000 { core::hint::spin_loop(); } //  CPU attends un peu sans rien faire. boucle de temporisation
//     }
// }



/*
    #[unsafe(no_mangle)]
    Par défaut, Rust renomme les fonctions en interne (ça s'appelle le "mangling") pour éviter les conflits.
    _start deviendrait quelque chose comme _ZN6kernos6_startE.
    no_mangle dit : garde exactement le nom _start.
    Pourquoi ? Parce que le bootloader cherchera littéralement le symbole _start pour démarrer.

    pub extern "C" fn _start() -> !
    pub = public, visible depuis l'extérieur du programme.
    extern "C" = utilise la convention d'appel C (la façon dont les arguments et le retour sont gérés en assembleur). Le bootloader s'y attend.
    _start = le nom du point d'entrée, c'est une convention universelle en bare-metal.
    -> ! = encore le type "never" — le kernel ne doit jamais retourner. S'il retourne, il n'y a personne pour récupérer le résultat.
*/
#[unsafe(no_mangle)]
pub extern "C" fn _start(multiboot_addr: u64) -> ! {
    // Sauvegarde l'adresse Multiboot2 pour que le shell puisse y accéder
    unsafe { *addr_of_mut!(MULTIBOOT_ADDR) = multiboot_addr; }

    // Init mem
    mem::allocator::init();

    // GDT + TSS pour ring 3
    unsafe extern "C" { static stack_top: u8; }
    let kstack = addr_of!(stack_top) as u64;
    gdt::init(kstack);

    // Initialise l'affichage : framebuffer si disponible, sinon VGA texte
    if let Some(fb) = multiboot::find_framebuffer(multiboot_addr) {
        io::framebuffer::init(fb);
        unsafe { (*addr_of_mut!(io::framebuffer::FB_WRITER)).clear_screen(); }
    } else {
        // addr_of_mut! → pointeur brut vers WRITER sans créer de référence (obligatoire en Rust edition 2024)
        // (*...) → déréférencement du pointeur pour accéder aux méthodes 
        unsafe { (*addr_of_mut!(io::vga::WRITER)).clear(); }         // efface l'écran et remet le curseur à (0,0)
        unsafe { (*addr_of_mut!(io::vga::WRITER)).color = 0x0B; }    // couleur : cyan clair sur noir
    }

    fs::kfs::init();
    interrupt::init();  // charge l'IDT
    drivers::pic::init();        // remapping + init PIC
    drivers::timer::init(100);   // 100 Hz = 10ms par tick
    unsafe { drivers::mouse::init(); }
    mem::frame::init(multiboot_addr);

    // Enregistre le kernel comme tâche 0
    unsafe {
        (*addr_of_mut!(task::scheduler::TASKS))[0].active = true;
        // Sauvegarde le CR3 du boot — kernel task utilise toujours ce CR3.
        // Le timer stub le chargera à chaque retour vers la tâche kernel.
        let boot_cr3 = mem::paging::read_cr3();
        (*addr_of_mut!(task::scheduler::TASKS))[0].cr3 = boot_cr3;
        *addr_of_mut!(task::scheduler::NEXT_CR3) = boot_cr3;
    }

    // Active les interruptions
    unsafe { core::arch::asm!("sti", options(nostack)); }

    // test exception devide 0
    //// unsafe { core::arch::asm!("div rax", in("rax") 0u64, options(nostack)); }

    // Tache de test : affiche un message en boucle
    // task::scheduler::spawn(task_test);
    // task::scheduler::spawn(task_test2);

    // Test window
    let term_idx = ui::window::create_window(10, 10, 400, 800, "Terminal");
    ui::window::set_focused_win(term_idx);
    // Lie le writer à la zone de contenue de la fenêtre Terminal
    io::framebuffer::bind_writer_to_win(term_idx);

    ui::window::create_window(420, 10, 400, 800, "Fichiers");

    // Fenêtre éditeur (index 2) — créée cachée, affichée par la commande `edit`
    let ed_idx = ui::window::create_window(120, 60, 520, 640, "Editeur");
    unsafe { (*addr_of_mut!(ui::window::WINDOWS))[ed_idx].visible = false; }

    ui::window::draw_all();
    ui::taskbar::draw();
    ui::filewin::draw();

    println!("KernOS v0.1");

    shell::prompt();

    crate::io::framebuffer::swap_buffers();

   

    // centre la souris et sauvegarde les pixels sous le curseur
    drivers::mouse::init_cursor();

    // La tâche 0 EST l'interface : elle traite clavier et souris, puis dort
    // jusqu'à la prochaine IRQ.
    loop {
        while let Some(event) = drivers::input::pop() {
            if event & drivers::input::MOUSE != 0 {
                klib::sync::without_irq(|| drivers::mouse::on_irq(event as u8));
            } else {
                drivers::keyboard::on_key(event as u8);
            }
        }
        unsafe { core::arch::asm!("hlt", options(nostack)); }
    }
}