// SPDX-License-Identifier: LGPL-3.0-or-later

//! Funlink v1: tell other local apps that yours is running, or find the apps that do.
//!
//! A **peer** announces its services to every hub on this machine every 5 seconds,
//! and says bye when dropped:
//!
//! ```no_run
//! use funlink::{Announcement, Protocol};
//! let peer = funlink::announce(
//!     Announcement::new("my-player", "My Player").service(Protocol::OfsWs, "ws://127.0.0.1:8080/ofs"),
//! )?;
//! println!("session {}, known by {} hubs", peer.session(), peer.hubs().len());
//! # Ok::<(), funlink::Error>(())
//! ```
//!
//! A **hub** binds the first free Funlink port and reports peers as they come and go:
//!
//! ```no_run
//! use funlink::{Hub, HubEvent, Protocol};
//! let hub = Hub::builder("My Player")
//!     .supports([Protocol::ButtplugWs])
//!     .start(|event: HubEvent| println!("{event:?}"))?;
//! # Ok::<(), funlink::Error>(())
//! ```
//!
//! Invalid announcements fail before anything is sent:
//!
//! ```
//! use funlink::{Announcement, ErrorCode, Protocol};
//! let error = funlink::announce(Announcement::new("my-game", "My Game").service(Protocol::Edi, "ws://127.0.0.1/"))
//!     .unwrap_err();
//! assert_eq!(error.code(), Some(ErrorCode::InvalidAnnounce));
//! assert!(error.to_string().contains("must use http"));
//! ```
//!
//! Everything runs on plain threads, without an async runtime. Set `FUNLINK_PORT` to
//! use a single port instead of 37420 to 37429.

#![warn(missing_docs)]

mod error;
mod http;
mod hub;
mod lan;
pub mod ofs;
mod peer;
mod protocol;

pub use error::{Error, ErrorCode};
pub use hub::{Hub, HubBuilder, HubEvent, LostReason, Peer};
pub use ofs::{OfsEvent, OfsPlayer, OfsServer, OfsServerBuilder};
pub use peer::{announce, Announcer, AnnouncerBuilder};
pub use protocol::{
    Announcement, CustomProtocol, HubInfo, HubStatus, PeerState, Protocol, Service, DEFAULT_PORTS,
};

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
