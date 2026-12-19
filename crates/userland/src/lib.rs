//! fileos-userland: one portable minimal userland for the 7 FileOS appliance OSes.
//! See README.md. Modules: applets (multicall coreutils), shell (mini-sh), dhcp (self-written
//! DHCPv4 client), init (PID1/starter), os (per-OS syscall glue), crypto (hashes).

pub mod applets;
pub mod crypto;
pub mod dhcp;
pub mod init;
pub mod os;
pub mod shell;
pub mod sys;
