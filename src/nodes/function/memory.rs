//! Límite de memoria del motor de JavaScript de un nodo `function`.
//!
//! No se usa `set_memory_limit` de QuickJS a secas: hace fallar la primera
//! reserva que no cabe, sea cual sea, y a QuickJS eso le sienta mal cuando es
//! una suya interna. Sin sitio para crear el error lanza `null`, una
//! microtarea que no cabe se pierde (y la función se queda esperando para
//! siempre) y, al crecer un objeto con muchas claves, llega a caerse el
//! proceso entero.
//!
//! Aquí un reservador cuenta lo que ocupa el motor y, al pasar del límite,
//! solo lo apunta: es el intérprete quien para el código al consultarlo, entre
//! instrucción e instrucción, igual que con el tiempo máximo. Las reservas
//! solo fallan si piden de una vez más que todo el límite o si se llega al
//! doble (una función nativa que no para, como `split` sobre un texto enorme).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

use rquickjs::allocator::{Allocator, RustAllocator};

/// Lo que se añade al tope una vez superado, para que quepan el error y lo
/// que haga falta hasta salir de la función.
const RESERVE: usize = 1024 * 1024;

/// Fracción del límite (1/4) que puede seguir ocupada, recogida la basura,
/// después de superarlo. Con más, lo siguiente volvería a fallar.
const RETAINED_FRACTION: usize = 4;

/// Lo que ocupa un motor y si se ha pasado de su límite.
///
/// Solo lo cambia quien tiene bloqueado el motor, así que basta con leer y
/// escribir: no hacen falta sumas atómicas, que se notarían en cada reserva.
pub struct Memory {
    /// En bytes; `usize::MAX`, sin límite.
    limit: AtomicUsize,
    used: AtomicUsize,
    exceeded: AtomicBool,
}

impl Memory {
    /// Empieza sin límite: ver [`set_limit`](Self::set_limit).
    pub fn new() -> Arc<Self> {
        Arc::new(Memory {
            limit: AtomicUsize::new(usize::MAX),
            used: AtomicUsize::new(0),
            exceeded: AtomicBool::new(false),
        })
    }

    pub fn set_limit(&self, limit: Option<usize>) {
        self.limit.store(limit.unwrap_or(usize::MAX), Relaxed);
    }

    /// Si el motor ocupa ahora mismo más de lo permitido; en ese caso queda
    /// apuntado.
    pub fn is_over(&self) -> bool {
        let over = self.used.load(Relaxed) > self.limit.load(Relaxed);
        if over {
            self.exceeded.store(true, Relaxed);
        }
        over
    }

    /// Si se ha superado el límite desde la última llamada a [`clear`](Self::clear).
    pub fn exceeded(&self) -> bool {
        self.exceeded.load(Relaxed)
    }

    pub fn clear(&self) {
        self.exceeded.store(false, Relaxed);
    }

    /// Si, ya recogida la basura, queda ocupado tanto que no compensa seguir.
    pub fn is_clogged(&self) -> bool {
        self.used.load(Relaxed) > self.limit.load(Relaxed) / RETAINED_FRACTION
    }

    /// El error que ve el usuario.
    pub fn error(&self) -> String {
        let mib = self.limit.load(Relaxed) as f64 / (1024.0 * 1024.0);
        format!("la función ha superado el límite de memoria de {mib} MiB")
    }

    /// Si se puede reservar un bloque de `size` bytes en lugar de otro de `old`.
    fn admits(&self, size: usize, old: usize) -> bool {
        let limit = self.limit.load(Relaxed);
        let reserve = if self.exceeded() { RESERVE } else { 0 };
        let cap = limit.saturating_mul(2).saturating_add(reserve);
        let fits = size <= limit && self.used.load(Relaxed) - old <= cap - size.min(cap);
        if !fits {
            self.exceeded.store(true, Relaxed);
        }
        fits
    }

    fn replace(&self, old: usize, new: usize) {
        self.used
            .store(self.used.load(Relaxed) - old + new, Relaxed);
    }
}

/// El reservador de Rust, contando en `Memory` lo que ocupa cada motor.
pub struct Metered(pub Arc<Memory>);

impl Metered {
    fn count(&self, block: *mut u8) -> *mut u8 {
        if !block.is_null() {
            // SAFETY: `block` acaba de salir de `RustAllocator`.
            self.0
                .replace(0, unsafe { RustAllocator::usable_size(block) });
        }
        block
    }
}

// SAFETY: todos los bloques son de `RustAllocator`, que cumple el contrato del
// trait; aquí solo se cuentan o se devuelve nulo, que el contrato permite.
// rquickjs no ofrece otra forma de contar lo que ocupa un motor sin recorrerlo.
unsafe impl Allocator for Metered {
    fn alloc(&mut self, size: usize) -> *mut u8 {
        if !self.0.admits(size, 0) {
            return std::ptr::null_mut();
        }
        self.count(RustAllocator.alloc(size))
    }

    fn calloc(&mut self, count: usize, size: usize) -> *mut u8 {
        if !self.0.admits(count.saturating_mul(size), 0) {
            return std::ptr::null_mut();
        }
        self.count(RustAllocator.calloc(count, size))
    }

    unsafe fn dealloc(&mut self, ptr: *mut u8) {
        // SAFETY: quien llama garantiza que `ptr` salió de este reservador.
        unsafe {
            self.0.replace(RustAllocator::usable_size(ptr), 0);
            RustAllocator.dealloc(ptr);
        }
    }

    unsafe fn realloc(&mut self, ptr: *mut u8, new_size: usize) -> *mut u8 {
        // SAFETY: como en `dealloc`; si falla, el bloque viejo sigue valiendo.
        unsafe {
            let old = RustAllocator::usable_size(ptr);
            if !self.0.admits(new_size, old) {
                return std::ptr::null_mut();
            }
            let block = RustAllocator.realloc(ptr, new_size);
            if !block.is_null() {
                self.0.replace(old, RustAllocator::usable_size(block));
            }
            block
        }
    }

    unsafe fn usable_size(ptr: *mut u8) -> usize {
        // SAFETY: como en `dealloc`.
        unsafe { RustAllocator::usable_size(ptr) }
    }
}
