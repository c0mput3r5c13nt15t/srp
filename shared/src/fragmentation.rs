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

//! Sends messages through the tunnel that do not fit into one QUIC datagram.
//!
//! A QUIC datagram must fit into one packet, which leaves 1,406 bytes of UDP
//! payload on a normal internet path. Larger messages are split into
//! fragments, and the other side puts them together again:
//!
//! ```text
//! message:  [ 0 | client id: 63 bits | UDP payload ]      (see `crate::datagram`)
//! fragment: [ 1 | number: 31 bits | index: u8 | count: u8 | part of the message ]
//! ```
//!
//! The first bit tells them apart: client ids are counted up from 1 and never
//! get that large. `number` is the same for all fragments of a message.
//! Fragments are not sent again: if one is lost, the whole message is lost,
//! as with IP fragments.

use std::collections::VecDeque;

use bytes::{BufMut, Bytes, BytesMut};
use quinn::{Connection, SendDatagramError};
use thiserror::Error;

use crate::datagram::{HEADER_SIZE, UDP_BUFFER_SIZE_BYTES};

const FRAGMENT_FLAG: u32 = 1 << 31;
const FRAGMENT_HEADER_SIZE: usize = 6;

/// Largest message: a client id and the largest UDP payload.
const MAX_MESSAGE_SIZE: usize = HEADER_SIZE + UDP_BUFFER_SIZE_BYTES;

/// Incomplete messages kept per tunnel. Together with [`MAX_MESSAGE_SIZE`]
/// this limits the memory to about 4 MiB.
const MAX_INCOMPLETE: usize = 64;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum FragmentError {
    #[error("fragment of {0} bytes is too short")]
    TooShort(usize),
    #[error("fragment {index} of {count} is invalid")]
    InvalidIndex { index: u8, count: u8 },
    #[error("fragments add up to more than the largest UDP datagram")]
    MessageTooLarge,
}

/// Sends messages through one tunnel, in fragments where necessary.
#[derive(Default)]
pub struct Sender {
    next_number: u32,
}

impl Sender {
    pub fn send(
        &mut self,
        connection: &Connection,
        message: Bytes,
    ) -> Result<(), SendDatagramError> {
        match connection.send_datagram(message.clone()) {
            Err(SendDatagramError::TooLarge) => {}
            result => return result,
        }
        let max_size = connection
            .max_datagram_size()
            .ok_or(SendDatagramError::UnsupportedByPeer)?;
        for fragment in self
            .split(&message, max_size)
            .ok_or(SendDatagramError::TooLarge)?
        {
            connection.send_datagram(fragment)?;
        }
        Ok(())
    }

    /// Split `message` into fragments of at most `max_size` bytes. `None` if
    /// that takes more fragments than can be counted.
    fn split<'a>(
        &mut self,
        message: &'a [u8],
        max_size: usize,
    ) -> Option<impl Iterator<Item = Bytes> + use<'a>> {
        let part_size = max_size
            .checked_sub(FRAGMENT_HEADER_SIZE)
            .filter(|&size| size > 0)?;
        let count = u8::try_from(message.len().div_ceil(part_size)).ok()?;
        let number = self.next_number;
        self.next_number = (number + 1) % FRAGMENT_FLAG;

        Some(
            (0..count)
                .zip(message.chunks(part_size))
                .map(move |(index, part)| {
                    let mut fragment = BytesMut::with_capacity(FRAGMENT_HEADER_SIZE + part.len());
                    fragment.put_u32(FRAGMENT_FLAG | number);
                    fragment.put_u8(index);
                    fragment.put_u8(count);
                    fragment.extend_from_slice(part);
                    fragment.freeze()
                }),
        )
    }
}

/// Puts the fragments received through one tunnel together.
#[derive(Default)]
pub struct Receiver {
    /// Oldest first.
    incomplete: VecDeque<Incomplete>,
}

struct Incomplete {
    number: u32,
    parts: Vec<Option<Bytes>>,
    size: usize,
}

impl Receiver {
    /// Process one QUIC datagram. Returns a message if `data` is or completes one.
    pub fn receive(&mut self, mut data: Bytes) -> Result<Option<Bytes>, FragmentError> {
        if data.first().is_none_or(|byte| byte & 0x80 == 0) {
            return Ok(Some(data));
        }
        let &[a, b, c, d, index, count, ..] = &data[..] else {
            return Err(FragmentError::TooShort(data.len()));
        };
        if index >= count {
            return Err(FragmentError::InvalidIndex { index, count });
        }
        let number = u32::from_be_bytes([a, b, c, d]);
        let part = data.split_off(FRAGMENT_HEADER_SIZE);

        let position = match self.incomplete.iter().position(|m| m.number == number) {
            Some(position) => position,
            None => {
                // A fragment was lost if this is full: give up on the oldest.
                if self.incomplete.len() == MAX_INCOMPLETE {
                    self.incomplete.pop_front();
                }
                self.incomplete.push_back(Incomplete {
                    number,
                    parts: vec![None; count.into()],
                    size: 0,
                });
                self.incomplete.len() - 1
            }
        };
        let message = &mut self.incomplete[position];
        let Some(slot) = message.parts.get_mut(usize::from(index)) else {
            return Err(FragmentError::InvalidIndex { index, count });
        };
        if slot.is_some() {
            return Ok(None); // duplicate
        }
        message.size += part.len();
        if message.size > MAX_MESSAGE_SIZE {
            self.incomplete.remove(position);
            return Err(FragmentError::MessageTooLarge);
        }
        *slot = Some(part);

        if message.parts.iter().any(Option::is_none) {
            return Ok(None);
        }
        let mut complete = BytesMut::with_capacity(message.size);
        for part in message.parts.iter().flatten() {
            complete.extend_from_slice(part);
        }
        self.incomplete.remove(position);
        Ok(Some(complete.freeze()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datagram;

    const MAX_SIZE: usize = 1414; // QUIC datagram on a 1,500 byte path

    fn message(payload_size: usize) -> Bytes {
        let payload: Vec<u8> = (0..payload_size).map(|i| i as u8).collect();
        datagram::encode(7, &payload)
    }

    fn split(sender: &mut Sender, message: &Bytes) -> Vec<Bytes> {
        sender.split(message, MAX_SIZE).unwrap().collect()
    }

    #[test]
    fn wire_format_is_stable() {
        let mut sender = Sender { next_number: 5 };
        let fragments: Vec<_> = sender.split(b"abcde", 9).unwrap().collect();
        assert_eq!(
            fragments,
            [
                &b"\x80\0\0\x05\0\x02abc"[..],
                &b"\x80\0\0\x05\x01\x02de"[..]
            ]
        );
    }

    #[test]
    fn small_messages_are_passed_on_unchanged() {
        let mut receiver = Receiver::default();
        for message in [message(0), message(1000), Bytes::new()] {
            assert_eq!(receiver.receive(message.clone()), Ok(Some(message)));
        }
    }

    #[test]
    fn fragments_in_any_order_give_the_message() {
        let mut sender = Sender::default();
        let mut receiver = Receiver::default();
        for size in [1407, 1452, 9000, UDP_BUFFER_SIZE_BYTES] {
            let message = message(size);
            let mut fragments = split(&mut sender, &message);
            assert!(fragments.iter().all(|f| f.len() <= MAX_SIZE));
            fragments.reverse();
            let last = fragments.pop().unwrap();
            for fragment in fragments {
                // The second copy must not count as another part.
                assert_eq!(receiver.receive(fragment.clone()), Ok(None));
                assert_eq!(receiver.receive(fragment), Ok(None));
            }
            assert_eq!(receiver.receive(last), Ok(Some(message)));
        }
        assert!(receiver.incomplete.is_empty());
    }

    #[test]
    fn fragments_of_different_messages_are_not_mixed() {
        let mut sender = Sender::default();
        let mut receiver = Receiver::default();
        let (a, b) = (message(2000), message(2500));
        let (fragments_a, fragments_b) = (split(&mut sender, &a), split(&mut sender, &b));

        assert_eq!(receiver.receive(fragments_a[0].clone()), Ok(None));
        assert_eq!(receiver.receive(fragments_b[1].clone()), Ok(None));
        assert_eq!(receiver.receive(fragments_a[1].clone()), Ok(Some(a)));
        assert_eq!(receiver.receive(fragments_b[0].clone()), Ok(Some(b)));
    }

    #[test]
    fn lost_fragments_do_not_use_up_memory_or_block_later_messages() {
        let mut sender = Sender::default();
        let mut receiver = Receiver::default();
        for _ in 0..10 * MAX_INCOMPLETE {
            let fragments = split(&mut sender, &message(2000));
            assert_eq!(receiver.receive(fragments[0].clone()), Ok(None));
        }
        assert_eq!(receiver.incomplete.len(), MAX_INCOMPLETE);

        let message = message(2000);
        let fragments = split(&mut sender, &message);
        assert_eq!(receiver.receive(fragments[0].clone()), Ok(None));
        assert_eq!(receiver.receive(fragments[1].clone()), Ok(Some(message)));
    }

    #[test]
    fn invalid_fragments_are_rejected() {
        let mut receiver = Receiver::default();
        let mut receive = |data: &[u8]| receiver.receive(Bytes::copy_from_slice(data));
        assert_eq!(receive(&[0x80; 5]), Err(FragmentError::TooShort(5)));
        assert_eq!(
            receive(&[0x80, 0, 0, 0, 2, 2]),
            Err(FragmentError::InvalidIndex { index: 2, count: 2 })
        );
        // The count differs from the first fragment of the same message.
        assert_eq!(receive(&[0x80, 0, 0, 1, 0, 2]), Ok(None));
        assert_eq!(
            receive(&[0x80, 0, 0, 1, 2, 3]),
            Err(FragmentError::InvalidIndex { index: 2, count: 3 })
        );
    }

    #[test]
    fn the_size_of_a_message_is_limited() {
        let mut receiver = Receiver::default();
        let mut fragment = vec![0; 40_000];
        fragment[0] = 0x80;
        fragment[5] = 3;
        assert_eq!(receiver.receive(fragment.clone().into()), Ok(None));
        fragment[4] = 1;
        assert_eq!(
            receiver.receive(fragment.into()),
            Err(FragmentError::MessageTooLarge)
        );
        assert!(receiver.incomplete.is_empty());
    }

    #[test]
    fn numbers_stay_below_the_flag() {
        let mut sender = Sender {
            next_number: FRAGMENT_FLAG - 1,
        };
        split(&mut sender, &message(2000));
        assert_eq!(sender.next_number, 0);
    }
}
