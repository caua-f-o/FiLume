//! Cores e dobras de código (Lexilla, core/src/lexer.cpp).

use crate::{ffi, to_c};
use std::ptr::NonNull;

/// Cópia do texto analisada aos poucos, linha a linha.
pub struct Lexer(NonNull<ffi::FlLex>);

// SAFETY: o objeto não depende da thread que o criou e só é usado por `&mut`
// ou lido por `&` (as leituras não mudam nada).
unsafe impl Send for Lexer {}

impl Lexer {
    pub fn new(name: &str) -> Option<Lexer> {
        // SAFETY: string C válida durante a chamada.
        NonNull::new(unsafe { ffi::fl_lex_new(to_c(name).as_ptr()) }).map(Lexer)
    }
    pub fn set(&mut self, key: &str, value: &str) {
        unsafe { ffi::fl_lex_set(self.0.as_ptr(), to_c(key).as_ptr(), to_c(value).as_ptr()) }
    }
    pub fn words(&mut self, list: usize, words: &str) {
        unsafe { ffi::fl_lex_words(self.0.as_ptr(), list as i32, to_c(words).as_ptr()) }
    }
    /// Troca `del` bytes a partir de `at`. `false`: faltou memória.
    pub fn edit(&mut self, at: usize, del: usize, ins: &str) -> bool {
        // SAFETY: ponteiro e tamanho da mesma fatia; o núcleo copia.
        unsafe { ffi::fl_lex_edit(self.0.as_ptr(), at, del, ins.as_ptr().cast(), ins.len()) == 0 }
    }
    /// Analisa até o byte `until`, com no máximo cerca de `budget` bytes de
    /// trabalho. Devolve até onde as cores valem.
    pub fn run(&mut self, until: usize, budget: usize) -> usize {
        unsafe { ffi::fl_lex_run(self.0.as_ptr(), until, budget) }
    }
    /// Um estilo por byte.
    pub fn styles(&self) -> &[u8] {
        let mut n = 0;
        // SAFETY: o vetor vive até a próxima edição, que exige `&mut self`.
        unsafe {
            let p = ffi::fl_lex_styles(self.0.as_ptr(), &mut n);
            if n == 0 { &[] } else { std::slice::from_raw_parts(p, n) }
        }
    }
    /// Um nível de dobra por linha.
    pub fn levels(&self) -> &[i32] {
        let mut n = 0;
        // SAFETY: idem.
        unsafe {
            let p = ffi::fl_lex_levels(self.0.as_ptr(), &mut n);
            if n == 0 { &[] } else { std::slice::from_raw_parts(p, n) }
        }
    }
}

impl Drop for Lexer {
    fn drop(&mut self) {
        unsafe { ffi::fl_lex_free(self.0.as_ptr()) }
    }
}
