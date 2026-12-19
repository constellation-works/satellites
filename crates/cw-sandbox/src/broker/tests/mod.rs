//! The private parts of the broker: the frame, the ancestry walk and the
//! client's check of who serves the socket. Everything a caller can reach
//! is tested through the public API in `tests/broker*.rs`.

mod client;
mod frame;
mod peer;
