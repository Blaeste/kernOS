use core::arch::asm;
use core::arch::naked_asm;
use crate::println;
use crate::drivers::pic;				// pour appeler pic::eoi()
use crate::drivers::input;
use crate::drivers::timer;
use crate::syscall;

/* 
	Entrée IDT — 16 octets exacts lus directement par le CPU.
	L'adresse du handler est découpée en 3 morceaux : héritage du x86 16-bit,
	le format n'a jamais changé pour rester compatible. 
*/
#[derive(Clone, Copy)]		// permet de copier la struct (nécessaire pour [IdtEntry; 256])
#[repr(C)] 					// ordre des champs garanti = celui déclaré (le CPU lit cette struct directement)
pub struct IdtEntry {
	offset_low:     u16,    // bits  0-15  de l'adresse du handler
	selector:       u16,    // sélecteur de segment de code dans la GDT (0x08 = notre segment 64-bit)
	ist:            u8,     // Interrupt Stack Table — 0 = utilise la stack courante, pas de stack dédiée
	flags:          u8,     // attributs : 0x8E = 1000_1110 (present=1, DPL=0 kernel, type=interrupt gate 64-bit)
	offset_mid:     u16,    // bits 16-31 de l'adresse du handler
	offset_high:    u32,    // bits 32-63 de l'adresse du handler
	_reserved:      u32,    // réservé CPU — doit être 0, sinon comportement indéfini
}

impl IdtEntry {
	// Entrée nulle — pour pré-remplir les 256 slots avant de les configurer
	pub const fn empty() -> Self {
		IdtEntry {
			offset_low:		0,
			selector:		0,
			ist:			0,
			flags:			0,
			offset_mid:		0,
			offset_high:	0,
			_reserved:		0,
		}
	}

	/*
		Crée une entrée valide pointant vers un handler.
		handler as u64 → récupère l'adresse mémoire de la fonction
		Les 3 découpages (& 0xFFFF, >> 16, >> 32) extraient chaque partie de l'adresse 64-bit 
	*/
	pub fn new(handler: unsafe extern "C" fn()) -> Self {
		// adresse de la fonction en 64-bit
		let addr = handler as u64;
		IdtEntry {
			offset_low:		(addr & 0xFFFF) as u16,				// bits 0-15
			selector:		crate::gdt::KERNEL_CODE,			// segment de code de la GDT
			ist:			0,									// 0 = utilise la stack courante, pas de stack dédiée aux interruptions
			flags:			0x8E,								// 1000_1110 : present=1, DPL=0, type=interrupt gate
			offset_mid:		((addr >> 16) & 0xFFFF) as u16,		// bits 16-31
			offset_high:	((addr >> 32) & 0xFFFFFFFF) as u32,	// bits 32-63
			_reserved:		0,
		}
	}

	pub fn new_user(handler: unsafe extern "C" fn()) -> Self {
		let mut e = Self::new(handler);
		e.flags = 0xEE;
		e
	}
}

/*
	Table IDT complète — 256 entrées de 16 octets = 4096 octets.
	Entrées 0-31  : exceptions CPU (page fault, double fault, division par zéro...)
	Entrées 32-255 : interruptions matérielles et logicielles (clavier, timer...) 
*/
pub struct Idt {
	entries: [IdtEntry; 256],
}

/* 
	Pointeur IDT — structure de 10 octets passée à l'instruction lidt.
	#[repr(C, packed)] : pas de padding — le CPU exige exactement 2+8=10 octets consécutifs 
*/
#[repr(C, packed)]
struct IdtPointer {
	limit:	u16,	// taille totale de la table - 1 (256 * 16 - 1 = 4095)
	base:	u64,	// adresse mémoire du début de la table IDT
}

impl Idt {
	// Initialise une IDT avec 256 entrées vides
	pub const fn new() -> Self {
		Idt {
			entries: [IdtEntry::empty(); 256],
		}
	}

    // Handler kernel (DPL=0) — défaut
    pub fn set_handler(&mut self, index: u8, handler: unsafe extern "C" fn()) {
        self.entries[index as usize] = IdtEntry::new(handler);
    }

    // Handler accessible depuis ring 3 (DPL=3) — syscalls uniquement
    pub fn set_handler_user(&mut self, index: u8, handler: unsafe extern "C" fn()) {
        let mut entry = IdtEntry::new(handler);
        entry.flags = 0xEE;
        self.entries[index as usize] = entry;
    }

    /* 
		Charge l'IDT dans le registre IDTR du CPU via l'instruction lidt.
		Après ça, le CPU sait où chercher les handlers en cas d'exception. 
	*/
	pub fn load(&self) {
		let pointer = IdtPointer {
			limit: (256 * core::mem::size_of::<IdtEntry>() - 1) as u16,
			base: self as *const _ as u64,
		};
		unsafe {
			asm!("lidt [{}]", in(reg) &pointer, options(nostack));
		}
	}
}

// Numéros des exceptions CPU : voir la table exceptions! plus bas
pub const PAGE_FAULT:		u8 = 14;	// accès mémoire invalide

// Numéros IRQ dans l'IDT (après PIC : 32 + numéro IRQ)
pub const IRQ_TIMER:		u8 = 32;	// IRQ0 - horloge système
pub const IRQ_KEYBOARD:		u8 = 33;	// IRQ1 - clavier
pub const IRQ_CASCADE:		u8 = 34;	// IRQ2 - liaison PIC esclave
pub const IRQ_MOUSE:		u8 = 44;	// IRQ12 - souris
pub const INT_RESCHED:		u8 = 0x81;	// reschedule volontaire (yield, attente, exit)
pub const INT_SYSCALL:		u8 = 0x80;	// interrupt syscall


/// Point d'arrivée UNIQUE de toutes les exceptions CPU.
///
/// `cs` vient de la frame iretq : ses 2 bits bas donnent le ring du code fautif.
///   - ring 3 → seul le process est en cause : on le termine, le kernel continue
///   - ring 0 → bug du kernel : on garde la trace à l'écran et la tâche se fige
extern "C" fn exception_inner(vec: u64, error: u64, rip: u64, cs: u64) -> ! {
	let cr2: u64;
	unsafe { asm!("mov {}, cr2", out(reg) cr2, options(nostack)); }

	crate::klib::debug::dbg_str("!!! "); crate::klib::debug::dbg_str(exception_name(vec));
	crate::klib::debug::dbg_str(" RIP="); crate::klib::debug::dbg_hex(rip);
	crate::klib::debug::dbg_str(" ERR="); crate::klib::debug::dbg_hex(error);
	crate::klib::debug::dbg_str(" CR2="); crate::klib::debug::dbg_hex(cr2);
	crate::klib::debug::dbg_ln("");

	crate::io::framebuffer::PRINT_LOCK.force_unlock();
	println!("=== {} ===", exception_name(vec));
	println!(" RIP: 0x{:X} Error: 0x{:X}", rip, error);
	if vec == PAGE_FAULT as u64 {
		println!(" CR2: 0x{:X} ({}, page {})", cr2,
				if error & 2 != 0 { "ecriture" } else { "lecture" },
				if error & 1 != 0 { "protegee" } else { "non presente" });
	}

	if cs & 3 == 3 {
		println!(" -> process {} termine", unsafe { *core::ptr::addr_of!(crate::task::scheduler::CURRENT) });
		crate::task::scheduler::task_exit();
	}

	println!(" -> faute dans le KERNEL");
	unsafe { asm!("sti", options(nostack)); }
	loop {}
}


// ── Vrais handlers (appelés depuis les stubs) ──
pub extern "C" fn irq_timer_inner(rsp: u64) -> u64 {
	timer::tick();
    unsafe { pic::eoi(0); }
	crate::task::scheduler::schedule(rsp)
}

/// Reschedule volontaire : ni tick() (l'horloge avancerait), ni EOI (aucune IRQ en cours).
pub extern "C" fn resched_inner(rsp: u64) -> u64 {
	crate::task::scheduler::schedule(rsp)
}

pub extern "C" fn irq_keyboard_inner() {									
    let scancode = unsafe { pic::inb(0x60) };
	unsafe { pic::eoi(1); }	
	input::push(scancode as u16);
}

pub extern "C" fn irq_cascade_inner() {
    unsafe { pic::eoi(2); }
}

pub extern "C" fn irq_mouse_inner() {
	// Bit 0 = octet prêt, bit 5 = il vient de la souris. Au boot, une IRQ12 arrive
	// port vide : lire 0x60 rendrait un vieil octet, pris pour un début de paquet.
	let ready = unsafe { pic::inb(0x64) } & 0x21 == 0x21;
    let byte = unsafe { pic::inb(0x60) };
	unsafe { pic::eoi(12); }
	if ready { input::push(input::MOUSE | byte as u16); }
}

pub extern "C" fn syscall_inner(num: u64, a1: u64, a2: u64, a3: u64) -> u64 {
	syscall::syscall_handler(num, a1, a2, a3)
}

/// Stub qui peut changer de tâche : l'IRQ timer et le reschedule volontaire.
macro_rules! switch_stub { ($name:ident, $inner:path) => {
	#[unsafe(naked)]
	pub unsafe extern "C" fn $name() {
		naked_asm!(
			"cld",				// DF vient du ring 3 : à 1, les rep movs du kernel iraient à reculons
			// Sauvegarde les 15 registres sur la pile de la tache courante
			"push rax","push rbx","push rcx","push rdx",
			"push rsi","push rdi","push rbp",
			"push r8","push r9","push r10","push r11",
			"push r12","push r13","push r14","push r15",

			// Passe RSP en argument à irq_timer_inner(rsp)
			"mov rdi, rsp",
			"call {f}",
			"mov rsp, rax",

			// Charge le CR3 de la prochaine tâche - écrit apr schedule() dans NEXT_CR3.
			// Flush TLB implicite : chaque switch charge le CR3 même si identique.
			// Sûr ici : kernel stack (RSP) et kernel code sont mappés dans tous les CR3.
			"mov rax, [{nc}]",
			"mov cr3, rax",

			// Restaure les 15 registres depuis la pile de la NOUVELLE tâche
			"pop r15","pop r14","pop r13","pop r12",
			"pop r11","pop r10","pop r9","pop r8",
			"pop rbp","pop rdi","pop rsi","pop rdx",
			"pop rcx","pop rbx","pop rax",
			"iretq",
			f = sym $inner,
			nc = sym crate::task::scheduler::NEXT_CR3,
		);
	}
}}
switch_stub!(irq_timer_stub, irq_timer_inner);
switch_stub!(resched_stub, resched_inner);

#[unsafe(naked)]
pub unsafe extern "C" fn irq_keyboard_stub() {
    naked_asm!(
		"cld",				// DF vient du ring 3 : à 1, les rep movs du kernel iraient à reculons
        "push rax","push rbx","push rcx","push rdx",
        "push rsi","push rdi","push rbp",
        "push r8","push r9","push r10","push r11",
        "push r12","push r13","push r14","push r15",
        "call {f}",
        "pop r15","pop r14","pop r13","pop r12",
        "pop r11","pop r10","pop r9","pop r8",
        "pop rbp","pop rdi","pop rsi","pop rdx",
        "pop rcx","pop rbx","pop rax",
        "iretq",
        f = sym irq_keyboard_inner,
    );
}

#[unsafe(naked)]
pub unsafe extern "C" fn irq_cascade_stub() {
    naked_asm!(
		"cld",				// DF vient du ring 3 : à 1, les rep movs du kernel iraient à reculons
        "push rax","push rbx","push rcx","push rdx",
        "push rsi","push rdi","push rbp",
        "push r8","push r9","push r10","push r11",
        "push r12","push r13","push r14","push r15",
        "call {f}",
        "pop r15","pop r14","pop r13","pop r12",
        "pop r11","pop r10","pop r9","pop r8",
        "pop rbp","pop rdi","pop rsi","pop rdx",
        "pop rcx","pop rbx","pop rax",
        "iretq",
        f = sym irq_cascade_inner,
    );
}

#[unsafe(naked)]
pub unsafe extern "C" fn irq_mouse_stub() {
    naked_asm!(
		"cld",				// DF vient du ring 3 : à 1, les rep movs du kernel iraient à reculons
        "push rax","push rbx","push rcx","push rdx",
        "push rsi","push rdi","push rbp",
        "push r8","push r9","push r10","push r11",
        "push r12","push r13","push r14","push r15",
        "call {f}",
        "pop r15","pop r14","pop r13","pop r12",
        "pop r11","pop r10","pop r9","pop r8",
        "pop rbp","pop rdi","pop rsi","pop rdx",
        "pop rcx","pop rbx","pop rax",
        "iretq",
        f = sym irq_mouse_inner,
    );
}

#[unsafe(naked)]
pub unsafe extern "C" fn syscall_stub() {
 	naked_asm!(
		"cld",				// DF vient du ring 3 : à 1, les rep movs du kernel iraient à reculons
        "push rax","push rbx","push rcx","push rdx",
        "push rsi","push rdi","push rbp",
        "push r8","push r9","push r10","push r11",
        "push r12","push r13","push r14","push r15",
        "mov rcx, rdx",
		"mov rdx, rsi",
		"mov rsi, rdi",
		"mov rdi, rax",
        "call {f}",
		// Ecrase le slot rex sauvegardé (RSP+112 = 14eme u64 depuis RSP)
		// avec la valeur de retour du syscall - sinon pop rax restaurerait
		// le numéro syscall original au lieu du résultat.
		"mov qword ptr [rsp + 112], rax",
        "pop r15","pop r14","pop r13","pop r12",
        "pop r11","pop r10","pop r9","pop r8",
        "pop rbp","pop rdi","pop rsi","pop rdx",
        "pop rcx","pop rbx","pop rax",
        "iretq",
        f = sym syscall_inner,
    );
}

/// À partir d'UNE table, génère pour chaque exception son stub, son nom et son
/// inscription dans l'IDT.
///
/// Le CPU n'empile un code d'erreur que pour certaines exceptions. Pour les
/// autres le stub empile un 0 : la pile a toujours la même forme, et RSP reste
/// aligné sur 16 au moment du call.
///
///   [rsp] = erreur   [rsp+8] = RIP   [rsp+16] = CS
macro_rules! exceptions {
	($( $vec:literal $stub:ident $push:literal $name:literal )*) => {
		$(
			#[unsafe(naked)]
			unsafe extern "C" fn $stub() {
				naked_asm!(
					"cld",
					$push,
					"mov rdi, {v}",
					"mov rsi, [rsp]",
					"mov rdx, [rsp + 8]",
					"mov rcx, [rsp + 16]",
					"call {f}",
					v = const $vec,
					f = sym exception_inner,
				);
			}
		)*

		fn exception_name(vec: u64) -> &'static str {
			match vec { $( $vec => $name, )* _ => "Exception inconnue" }
		}

		fn init_exceptions(idt: &mut Idt) {
			$( idt.set_handler($vec, $stub); )*
		}
	};
}


// "push 0" = le CPU n'empile pas de code d'erreur    "" = il en empile un
exceptions! {
	0	exc_divide		"push 0"	"Division par zero"
	1	exc_debug		"push 0"	"Debug"
	2	exc_nmi			"push 0"	"NMI"
	3	exc_breakpoint	"push 0"	"Breakpoint"
	4	exc_overflow	"push 0"	"Overflow"
	5	exc_bound		"push 0"	"Bound Range"
	6	exc_opcode		"push 0"	"Instruction invalide"
	7	exc_fpu			"push 0"	"FPU indisponible"
	8	exc_double		""			"Double Fault"
	10	exc_tss			""			"TSS invalide"
	11	exc_segment		""			"Segment absent"
	12	exc_stack		""			"Stack Fault"
	13	exc_gpf			""			"General Protection Fault"
	14	exc_page		""			"Page Fault"
	16	exc_x87			"push 0"	"Erreur FPU"
	17	exc_align		""			"Alignement"
	19	exc_simd		"push 0"	"Erreur SIMD"
}

// Initialise l'IDT avec tous les handlers
pub fn init() {
	unsafe {
		let idt = core::ptr::addr_of_mut!(IDT);
		init_exceptions(&mut *idt);
		(*idt).set_handler(IRQ_TIMER,   		irq_timer_stub);
		(*idt).set_handler(IRQ_KEYBOARD, 		irq_keyboard_stub);
		(*idt).set_handler(IRQ_CASCADE, 		irq_cascade_stub);
		(*idt).set_handler(IRQ_MOUSE,   		irq_mouse_stub);
		(*idt).set_handler(INT_RESCHED,			resched_stub);
		(*idt).set_handler_user(INT_SYSCALL,	syscall_stub);
		(*idt).load();
	}
}

// IDT globale — une seule instance pour tout le kernel
pub static mut IDT: Idt = Idt::new();