//! Core of Crema, the MocaccinoOS display manager: everything that does not need a GUI toolkit,
//! so it can be tested without a display.

pub mod auth;
pub mod autologin;
pub mod clock;
pub mod config;
pub mod greetd;
pub mod i18n;
pub mod logging;
pub mod nav;
pub mod power;
pub mod remember;
pub mod shell;
pub mod sessions;
pub mod users;

#[cfg(test)]
mod testutil;
