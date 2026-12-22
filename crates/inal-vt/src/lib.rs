//! inalterm's terminal logic that needs no window: the bytes a key sends (`keys`) and what the shell's output reports
//! besides the screen (`osc`, `status`). The PC (inal-term) and the phone (inal-mobile) use the same code, so a key on
//! the phone reaches the program exactly as the same key on the PC.

pub mod keys;
pub mod osc;
pub mod status;
