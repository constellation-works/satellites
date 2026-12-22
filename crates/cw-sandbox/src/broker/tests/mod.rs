//! The private parts of the broker: the frame, the ancestry walk, the
//! client's check of who serves the socket, and a sweep's answer to each
//! thing the kernel can say about an owner. Everything a caller can reach
//! is tested through the public API in `tests/broker*.rs`.

mod client;
mod frame;
mod peer;
mod request;
mod socket;
