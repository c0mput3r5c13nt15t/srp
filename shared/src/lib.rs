/*
 *  SRP - Secure Reverse Proxy
 *  Copyright (C) 2026  SRP Team
 *
 *  This program is free software: you can redistribute it and/or modify
 *  it under the terms of the GNU Affero General Public License as
 *  published by the Free Software Foundation, either version 3 of the
 *  License, or (at your option) any later version.
 *
 *  This program is distributed in the hope that it will be useful,
 *  but WITHOUT ANY WARRANTY; without even the implied warranty of
 *  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 *  GNU Affero General Public License for more details.
 *
 *  You should have received a copy of the GNU Affero General Public License
 *  along with this program.  If not, see <https://www.gnu.org/licenses/>.
 */

//! Code shared by `srp_gateway` and `srp_proxy`.

pub mod cli;
pub mod client_table;
pub mod config;
pub mod datagram;
pub mod fragmentation;
pub mod healthchecks;
pub mod logging;
pub mod protocol;
pub mod quic;
pub mod server_name;
pub mod service;
pub mod syslog;
pub mod tasks;
pub mod tcp_relay;
pub mod traffic;

pub use cli::Args;
