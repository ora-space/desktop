# ora-remote-protocol

The wire contract between Ora and `ora-remote-helper`, the program Ora runs on a server for a
project that lives there. Both sides compile against this crate, so a message has one definition.

- **Frames**: 4-byte big-endian length, 1-byte type (`0x01`, JSON), payload; at most 64 MiB. A
  message too large to send is refused before any byte is written.
- **Requests** carry an id, a method name and parameters, and get exactly one reply. `Method` ties
  each parameter type to its name and reply type; `Call::decode` is the helper's side of it.
- **Notifications** only announce what a query would answer too, because they are lost with the
  stream. Command output is never pushed: Ora fetches it, so a noisy command cannot hold up
  heartbeats or other requests.
- **Versions**: `helper/hello` is always the first request and names the range of versions Ora
  speaks. The helper picks the newest common one, or answers `incompatible` with its own range
  without touching the server. The framing, that method's name, its `protocol` field and the
  `incompatible` reply must stay readable for every later version.
- **Errors and outcomes**: an error reply to a write or a command means this request started
  nothing. Once an operation is registered, its result is an `OperationReport`, failures included.
- **Liveness**: Ora sends `helper/ping` when it has nothing else to send. A helper that hears
  nothing for 90 seconds exits. Running commands are not affected.

Enable the `tokio` feature for async framing; the helper builds without it.

Paths on the server are `RemotePath`, never `std::path::Path`, because Ora may run on Windows. The
crate knows no transport and has no notion of agents, tool protocols or approvals.
