//! `plugin_netcode` — Pure-Rust dedicated server & client state replication plugin.
//!
//! Zero external crates beyond `engine_sdk` (and `std`), zero Lua.
//! - Deterministic binary packet codec (`NetPacket`) with strict validation.
//! - Bounded, tick-sorted `SnapshotRing` with shortest-angle interpolation.
//! - Client-side `ClientPredictor` with server reconciliation & input replay.
//! - Optional non-blocking `127.0.0.1:0` UDP loopback socket with graceful
//!   in-memory loopback fallback, owned entirely by `NET_RUNTIME` and dropped
//!   cleanly on unload.

use std::collections::VecDeque;
use std::fmt;
use std::net::UdpSocket;
use std::sync::Mutex;

use engine_sdk::*;

const PACKET_MAGIC: &[u8; 4] = b"09NT";
const PACKET_VERSION: u8 = 1;
const KIND_CLIENT_INPUT: u8 = 1;
const KIND_SERVER_SNAPSHOT: u8 = 2;
const KIND_HEARTBEAT: u8 = 3;

pub const MOVE_SPEED: f32 = 6.0;
pub const INPUT_DT: f32 = 1.0 / 60.0;
pub const SNAPSHOT_RING_CAPACITY: usize = 32;
pub const MAX_PENDING_INPUTS: usize = 64;
const CORRECTION_EPSILON: f32 = 1e-3;

static NET_RUNTIME: Mutex<Option<NetRuntime>> = Mutex::new(None);

// ---------------------------------------------------------------------------
// Packet codec
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClientInputCmd {
    pub client_id: u32,
    pub seq: u32,
    pub move_xz: [f32; 2],
    pub dt: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ServerSnapshot {
    pub server_tick: u64,
    pub net_id: u32,
    pub last_ack_seq: u32,
    pub pos: [f32; 3],
    pub yaw: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum NetPacket {
    ClientInput {
        client_id: u32,
        seq: u32,
        move_xz: [f32; 2],
        dt: f32,
    },
    ServerSnapshot {
        server_tick: u64,
        net_id: u32,
        last_ack_seq: u32,
        pos: [f32; 3],
        yaw: f32,
    },
    Heartbeat {
        client_id: u32,
        server_tick: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetCodecError {
    Truncated,
    BadMagic,
    UnsupportedVersion(u8),
    UnknownKind(u8),
    NonFiniteFloat,
    TrailingBytes(usize),
}

impl fmt::Display for NetCodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => write!(f, "truncated netcode packet"),
            Self::BadMagic => write!(f, "bad netcode magic (expected 09NT)"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported netcode version {v}"),
            Self::UnknownKind(k) => write!(f, "unknown netcode packet kind {k}"),
            Self::NonFiniteFloat => write!(f, "non-finite float in netcode packet"),
            Self::TrailingBytes(n) => write!(f, "{n} trailing garbage bytes in netcode packet"),
        }
    }
}

impl std::error::Error for NetCodecError {}

fn check_finite(values: &[f32]) -> Result<(), NetCodecError> {
    if values.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(NetCodecError::NonFiniteFloat)
    }
}

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_f32(out: &mut Vec<u8>, v: f32) {
    out.extend_from_slice(&v.to_le_bytes());
}

struct PacketReader<'a> {
    bytes: &'a [u8],
    cursor: usize,
}

impl<'a> PacketReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, cursor: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], NetCodecError> {
        let end = self.cursor.checked_add(n).ok_or(NetCodecError::Truncated)?;
        if end > self.bytes.len() {
            return Err(NetCodecError::Truncated);
        }
        let slice = &self.bytes[self.cursor..end];
        self.cursor = end;
        Ok(slice)
    }

    fn u32(&mut self) -> Result<u32, NetCodecError> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    fn u64(&mut self) -> Result<u64, NetCodecError> {
        let s = self.take(8)?;
        let mut arr = [0u8; 8];
        arr.copy_from_slice(s);
        Ok(u64::from_le_bytes(arr))
    }

    fn f32(&mut self) -> Result<f32, NetCodecError> {
        let s = self.take(4)?;
        let v = f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
        if !v.is_finite() {
            return Err(NetCodecError::NonFiniteFloat);
        }
        Ok(v)
    }

    fn finish(&self) -> Result<(), NetCodecError> {
        if self.cursor != self.bytes.len() {
            Err(NetCodecError::TrailingBytes(self.bytes.len() - self.cursor))
        } else {
            Ok(())
        }
    }
}

impl NetPacket {
    pub fn encode(&self) -> Result<Vec<u8>, NetCodecError> {
        let mut out = Vec::with_capacity(40);
        out.extend_from_slice(PACKET_MAGIC);
        out.push(PACKET_VERSION);
        match self {
            Self::ClientInput {
                client_id,
                seq,
                move_xz,
                dt,
            } => {
                check_finite(&[move_xz[0], move_xz[1], *dt])?;
                out.push(KIND_CLIENT_INPUT);
                push_u32(&mut out, *client_id);
                push_u32(&mut out, *seq);
                push_f32(&mut out, move_xz[0]);
                push_f32(&mut out, move_xz[1]);
                push_f32(&mut out, *dt);
            }
            Self::ServerSnapshot {
                server_tick,
                net_id,
                last_ack_seq,
                pos,
                yaw,
            } => {
                check_finite(&[pos[0], pos[1], pos[2], *yaw])?;
                out.push(KIND_SERVER_SNAPSHOT);
                push_u64(&mut out, *server_tick);
                push_u32(&mut out, *net_id);
                push_u32(&mut out, *last_ack_seq);
                for v in pos {
                    push_f32(&mut out, *v);
                }
                push_f32(&mut out, *yaw);
            }
            Self::Heartbeat {
                client_id,
                server_tick,
            } => {
                out.push(KIND_HEARTBEAT);
                push_u32(&mut out, *client_id);
                push_u64(&mut out, *server_tick);
            }
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, NetCodecError> {
        if bytes.len() < 4 {
            return Err(NetCodecError::Truncated);
        }
        if &bytes[0..4] != PACKET_MAGIC {
            return Err(NetCodecError::BadMagic);
        }
        if bytes.len() < 5 {
            return Err(NetCodecError::Truncated);
        }
        if bytes[4] != PACKET_VERSION {
            return Err(NetCodecError::UnsupportedVersion(bytes[4]));
        }
        if bytes.len() < 6 {
            return Err(NetCodecError::Truncated);
        }
        let kind = bytes[5];
        let mut r = PacketReader::new(&bytes[6..]);
        let packet = match kind {
            KIND_CLIENT_INPUT => {
                let client_id = r.u32()?;
                let seq = r.u32()?;
                let mx = r.f32()?;
                let mz = r.f32()?;
                let dt = r.f32()?;
                Self::ClientInput {
                    client_id,
                    seq,
                    move_xz: [mx, mz],
                    dt,
                }
            }
            KIND_SERVER_SNAPSHOT => {
                let server_tick = r.u64()?;
                let net_id = r.u32()?;
                let last_ack_seq = r.u32()?;
                let px = r.f32()?;
                let py = r.f32()?;
                let pz = r.f32()?;
                let yaw = r.f32()?;
                Self::ServerSnapshot {
                    server_tick,
                    net_id,
                    last_ack_seq,
                    pos: [px, py, pz],
                    yaw,
                }
            }
            KIND_HEARTBEAT => {
                let client_id = r.u32()?;
                let server_tick = r.u64()?;
                Self::Heartbeat {
                    client_id,
                    server_tick,
                }
            }
            other => return Err(NetCodecError::UnknownKind(other)),
        };
        r.finish()?;
        Ok(packet)
    }
}

impl From<ClientInputCmd> for NetPacket {
    fn from(cmd: ClientInputCmd) -> Self {
        Self::ClientInput {
            client_id: cmd.client_id,
            seq: cmd.seq,
            move_xz: cmd.move_xz,
            dt: cmd.dt,
        }
    }
}

impl From<ServerSnapshot> for NetPacket {
    fn from(s: ServerSnapshot) -> Self {
        Self::ServerSnapshot {
            server_tick: s.server_tick,
            net_id: s.net_id,
            last_ack_seq: s.last_ack_seq,
            pos: s.pos,
            yaw: s.yaw,
        }
    }
}

// ---------------------------------------------------------------------------
// Snapshot ring & interpolation
// ---------------------------------------------------------------------------

fn wrap_angle_radians(angle: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    let pi = std::f32::consts::PI;
    let mut wrapped = angle % tau;
    if wrapped > pi {
        wrapped -= tau;
    } else if wrapped <= -pi {
        wrapped += tau;
    }
    wrapped
}

#[derive(Debug)]
pub struct SnapshotRing {
    capacity: usize,
    snapshots: Vec<ServerSnapshot>,
}

impl Default for SnapshotRing {
    fn default() -> Self {
        Self::with_capacity(SNAPSHOT_RING_CAPACITY)
    }
}

impl SnapshotRing {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            snapshots: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.snapshots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.snapshots.is_empty()
    }

    pub fn push(&mut self, snap: ServerSnapshot) {
        match self
            .snapshots
            .binary_search_by_key(&snap.server_tick, |s| s.server_tick)
        {
            Ok(idx) => self.snapshots[idx] = snap,
            Err(idx) => self.snapshots.insert(idx, snap),
        }
        while self.snapshots.len() > self.capacity {
            self.snapshots.remove(0);
        }
    }

    pub fn interpolate(&self, render_tick: f64) -> Option<([f32; 3], f32)> {
        let first = self.snapshots.first()?;
        let last = self.snapshots.last()?;
        if render_tick <= first.server_tick as f64 {
            return Some((first.pos, first.yaw));
        }
        if render_tick >= last.server_tick as f64 {
            return Some((last.pos, last.yaw));
        }

        for pair in self.snapshots.windows(2) {
            let a = &pair[0];
            let b = &pair[1];
            let ta = a.server_tick as f64;
            let tb = b.server_tick as f64;
            if render_tick >= ta && render_tick <= tb {
                let span = tb - ta;
                let t = if span > 0.0 {
                    ((render_tick - ta) / span) as f32
                } else {
                    0.0
                };
                let mut pos = [0.0f32; 3];
                for i in 0..3 {
                    pos[i] = a.pos[i] + (b.pos[i] - a.pos[i]) * t;
                }
                let dyaw = wrap_angle_radians(b.yaw - a.yaw);
                let yaw = wrap_angle_radians(a.yaw + dyaw * t);
                return Some((pos, yaw));
            }
        }
        Some((last.pos, last.yaw))
    }
}

// ---------------------------------------------------------------------------
// Client prediction & reconciliation
// ---------------------------------------------------------------------------

fn apply_move_step(pos: &mut [f32; 3], move_xz: [f32; 2], speed: f32, dt: f32) {
    pos[0] += move_xz[0] * speed * dt;
    pos[2] += move_xz[1] * speed * dt;
}

#[derive(Debug, Clone)]
pub struct ClientPredictor {
    predicted_pos: [f32; 3],
    speed: f32,
    pending: VecDeque<ClientInputCmd>,
}

impl Default for ClientPredictor {
    fn default() -> Self {
        Self::new([0.0, 0.0, 0.0])
    }
}

impl ClientPredictor {
    pub fn new(initial_pos: [f32; 3]) -> Self {
        Self {
            predicted_pos: initial_pos,
            speed: MOVE_SPEED,
            pending: VecDeque::new(),
        }
    }

    pub fn predicted_pos(&self) -> [f32; 3] {
        self.predicted_pos
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn record_input(&mut self, cmd: ClientInputCmd) {
        if !cmd.dt.is_finite() || !cmd.move_xz.iter().all(|v| v.is_finite()) {
            return;
        }
        apply_move_step(&mut self.predicted_pos, cmd.move_xz, self.speed, cmd.dt);
        self.pending.push_back(cmd);
        while self.pending.len() > MAX_PENDING_INPUTS {
            self.pending.pop_front();
        }
    }

    pub fn reconcile(
        &mut self,
        auth_pos: [f32; 3],
        last_ack_seq: u32,
        speed: f32,
    ) -> (bool, [f32; 3]) {
        let previous = self.predicted_pos;
        self.pending.retain(|cmd| cmd.seq > last_ack_seq);
        self.speed = speed;

        let mut replayed = auth_pos;
        for cmd in &self.pending {
            apply_move_step(&mut replayed, cmd.move_xz, speed, cmd.dt);
        }
        self.predicted_pos = replayed;

        let dx = replayed[0] - previous[0];
        let dy = replayed[1] - previous[1];
        let dz = replayed[2] - previous[2];
        let distance = (dx * dx + dy * dy + dz * dz).sqrt();
        (distance > CORRECTION_EPSILON, replayed)
    }
}

// ---------------------------------------------------------------------------
// Plugin runtime & ECS system
// ---------------------------------------------------------------------------

pub struct NetRuntime {
    socket: Option<UdpSocket>,
    udp_bound_port: u16,
    predictor: ClientPredictor,
    ring: SnapshotRing,
    last_input_seq: u32,
}

impl Default for NetRuntime {
    fn default() -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").ok();
        let mut udp_bound_port = 0u16;
        if let Some(s) = &socket {
            let _ = s.set_nonblocking(true);
            if let Ok(addr) = s.local_addr() {
                udp_bound_port = addr.port();
            }
        }
        Self {
            socket,
            udp_bound_port,
            predictor: ClientPredictor::default(),
            ring: SnapshotRing::default(),
            last_input_seq: 0,
        }
    }
}

/// Lossless loopback delivery: encodes on the sender side, optionally exercises
/// the non-blocking UDP socket, and always decodes the encoded bytes (or freshly
/// received datagram) so simulation never depends on host UDP timing.
fn loopback_roundtrip(runtime: &NetRuntime, packet: &NetPacket) -> Option<NetPacket> {
    let encoded = packet.encode().ok()?;
    if let (Some(socket), true) = (&runtime.socket, runtime.udp_bound_port != 0) {
        if socket
            .send_to(&encoded, ("127.0.0.1", runtime.udp_bound_port))
            .is_ok()
        {
            let mut buf = [0u8; 256];
            if let Ok(n) = socket.recv(&mut buf)
                && let Ok(received) = NetPacket::decode(&buf[..n])
            {
                return Some(received);
            }
        }
    }
    NetPacket::decode(&encoded).ok()
}

fn netcode_system(
    mut metrics: ResMut<NetcodeMetrics>,
    mut query: Query<(&mut Transform3D, &mut NetReplicated)>,
) {
    metrics.server_tick += 1;

    let mut guard = NET_RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
    let runtime = guard.get_or_insert_with(NetRuntime::default);
    metrics.udp_bound_port = runtime.udp_bound_port;

    let seq = metrics.pending_input_seq;
    let move_xz = metrics.pending_input_move;
    let seq_advanced = seq != runtime.last_input_seq;
    let move_nonzero = move_xz[0] != 0.0 || move_xz[1] != 0.0;

    if seq_advanced || move_nonzero {
        let cmd = ClientInputCmd {
            client_id: 1,
            seq,
            move_xz,
            dt: INPUT_DT,
        };
        metrics.packets_sent += 1;
        let input_loopback = loopback_roundtrip(runtime, &NetPacket::from(cmd));
        if let Some(NetPacket::ClientInput {
            client_id,
            seq: ack_seq,
            move_xz: applied_move,
            dt,
        }) = input_loopback
        {
            metrics.packets_received += 1;
            for (mut tf, mut net) in query.iter_mut() {
                if net.authority {
                    apply_move_step(&mut tf.translation, applied_move, MOVE_SPEED, dt);
                    net.last_ack_seq = ack_seq;
                }
            }
            runtime.predictor.record_input(ClientInputCmd {
                client_id,
                seq: ack_seq,
                move_xz: applied_move,
                dt,
            });
        }
        runtime.last_input_seq = seq;
    }

    let mut source_snaps = Vec::new();
    for (tf, net) in query.iter() {
        if net.authority {
            source_snaps.push(ServerSnapshot {
                server_tick: metrics.server_tick,
                net_id: net.net_id,
                last_ack_seq: net.last_ack_seq,
                pos: tf.translation,
                yaw: net.interp_yaw,
            });
        }
    }
    if source_snaps.is_empty() {
        for (tf, net) in query.iter() {
            source_snaps.push(ServerSnapshot {
                server_tick: metrics.server_tick,
                net_id: net.net_id,
                last_ack_seq: net.last_ack_seq,
                pos: tf.translation,
                yaw: net.interp_yaw,
            });
        }
    }

    let mut decoded_snaps = Vec::new();
    for snap in source_snaps {
        metrics.packets_sent += 1;
        if let Some(NetPacket::ServerSnapshot {
            server_tick,
            net_id,
            last_ack_seq,
            pos,
            yaw,
        }) = loopback_roundtrip(runtime, &NetPacket::from(snap))
        {
            metrics.packets_received += 1;
            let decoded = ServerSnapshot {
                server_tick,
                net_id,
                last_ack_seq,
                pos,
                yaw,
            };
            runtime.ring.push(decoded);
            let (corrected, _) =
                runtime
                    .predictor
                    .reconcile(decoded.pos, decoded.last_ack_seq, MOVE_SPEED);
            if corrected {
                metrics.corrections_applied += 1;
            }
            decoded_snaps.push(decoded);
        }
    }

    let render_tick = (metrics.server_tick as f64 - 1.0).max(0.0);
    let interpolated = runtime.ring.interpolate(render_tick);
    let mut replicated_count = 0u32;

    for (mut tf, mut net) in query.iter_mut() {
        replicated_count += 1;
        if net.authority {
            net.interp_pos = tf.translation;
        } else if let Some(snap) = decoded_snaps
            .iter()
            .find(|s| s.net_id == net.net_id)
            .or_else(|| decoded_snaps.last())
        {
            let pos = interpolated.map(|(p, _)| p).unwrap_or(snap.pos);
            tf.translation = pos;
            net.interp_pos = pos;
            net.interp_yaw = snap.yaw;
            net.last_ack_seq = snap.last_ack_seq;
        }
        if !net.interp_pos.iter().all(|v| v.is_finite()) {
            net.interp_pos = tf.translation;
        }
    }
    metrics.replicated_entities = replicated_count;
}

// ---------------------------------------------------------------------------
// FFI VTable boilerplate
// ---------------------------------------------------------------------------

#[inline(never)]
extern "C-unwind" fn sdk_id() -> StrSlice {
    StrSlice::from_str(SDK_ID)
}

#[inline(never)]
extern "C-unwind" fn name() -> StrSlice {
    StrSlice::from_str("plugin_netcode")
}

#[inline(never)]
extern "C-unwind" fn vtable_probe(nonce: u64) -> u64 {
    default_vtable_probe(nonce)
}

#[inline(never)]
extern "C-unwind" fn register_types(_registry: &mut bevy_reflect::TypeRegistry) {}

#[inline(never)]
extern "C-unwind" fn on_load(_world: &mut World) {
    let runtime = NetRuntime::default();
    println!(
        "[plugin_netcode] Loaded (udp_bound_port={}, snapshot_ring_cap={})",
        runtime.udp_bound_port, SNAPSHOT_RING_CAPACITY
    );
    *NET_RUNTIME.lock().unwrap_or_else(|e| e.into_inner()) = Some(runtime);
    _world.insert_resource(NetcodeMetrics::default());
}

#[inline(never)]
extern "C-unwind" fn register_systems(schedule: &mut Schedule) {
    schedule.add_systems(hot_system(netcode_system).in_set(EngineSet::Update));
}

#[inline(never)]
extern "C-unwind" fn on_unload(_world: &mut World) {
    let taken = NET_RUNTIME
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    drop(taken);
    println!("[plugin_netcode] Unloaded cleanly");
}

pub fn static_vtable() -> PluginVTable {
    PluginVTable {
        abi_version: PLUGIN_ABI_VERSION,
        abi_canary: PLUGIN_ABI_CANARY,
        sdk_id,
        name,
        vtable_probe,
        register_types,
        on_load,
        register_systems,
        on_unload,
    }
}

#[cfg_attr(not(feature = "static-link"), unsafe(no_mangle))]
pub unsafe extern "C-unwind" fn engine_plugin_entry() -> PluginVTable {
    static_vtable()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn make_snapshot(tick: u64, pos: [f32; 3], yaw: f32) -> ServerSnapshot {
        ServerSnapshot {
            server_tick: tick,
            net_id: 42,
            last_ack_seq: tick as u32,
            pos,
            yaw,
        }
    }

    #[test]
    fn packet_codec_roundtrip_and_rejects_corrupt_or_nan() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let packets = [
            NetPacket::ClientInput {
                client_id: 7,
                seq: 123,
                move_xz: [0.5, -1.25],
                dt: 1.0 / 60.0,
            },
            NetPacket::ServerSnapshot {
                server_tick: 9001,
                net_id: 11,
                last_ack_seq: 120,
                pos: [10.0, -2.5, 3.75],
                yaw: -0.75,
            },
            NetPacket::Heartbeat {
                client_id: 3,
                server_tick: 555,
            },
        ];
        for pkt in &packets {
            let bytes = pkt.encode().expect("encode valid packet");
            assert_eq!(&bytes[0..4], b"09NT");
            assert_eq!(bytes[4], 1u8);
            let decoded = NetPacket::decode(&bytes).expect("decode valid packet");
            assert_eq!(&decoded, pkt);
        }

        let valid = packets[0].encode().unwrap();
        assert_eq!(valid.len(), 26);

        // Bad magic.
        let mut bad_magic = valid.clone();
        bad_magic[0] = b'X';
        assert_eq!(
            NetPacket::decode(&bad_magic),
            Err(NetCodecError::BadMagic)
        );

        // Unsupported version.
        let mut bad_ver = valid.clone();
        bad_ver[4] = 2;
        assert_eq!(
            NetPacket::decode(&bad_ver),
            Err(NetCodecError::UnsupportedVersion(2))
        );

        // Unknown kind.
        let mut bad_kind = valid.clone();
        bad_kind[5] = 99;
        assert_eq!(
            NetPacket::decode(&bad_kind),
            Err(NetCodecError::UnknownKind(99))
        );

        // Truncated at several boundaries.
        assert_eq!(
            NetPacket::decode(&valid[..3]),
            Err(NetCodecError::Truncated)
        );
        assert_eq!(
            NetPacket::decode(&valid[..5]),
            Err(NetCodecError::Truncated)
        );
        assert_eq!(
            NetPacket::decode(&valid[..valid.len() - 1]),
            Err(NetCodecError::Truncated)
        );

        // Extra garbage bytes.
        let mut trailing = valid.clone();
        trailing.push(0);
        assert_eq!(
            NetPacket::decode(&trailing),
            Err(NetCodecError::TrailingBytes(1))
        );

        // Non-finite floats rejected on encode and decode (ClientInput & ServerSnapshot).
        for bad_val in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let nan_pkt = NetPacket::ClientInput {
                client_id: 1,
                seq: 1,
                move_xz: [bad_val, 0.0],
                dt: 0.016,
            };
            assert_eq!(nan_pkt.encode(), Err(NetCodecError::NonFiniteFloat));

            let nan_dt = NetPacket::ClientInput {
                client_id: 1,
                seq: 1,
                move_xz: [0.0, 0.0],
                dt: bad_val,
            };
            assert_eq!(nan_dt.encode(), Err(NetCodecError::NonFiniteFloat));

            let nan_snap = NetPacket::ServerSnapshot {
                server_tick: 1,
                net_id: 1,
                last_ack_seq: 0,
                pos: [0.0, bad_val, 0.0],
                yaw: 0.0,
            };
            assert_eq!(nan_snap.encode(), Err(NetCodecError::NonFiniteFloat));

            // Hand-craft payload carrying NaN bits that bypasses encode.
            let mut crafted = valid.clone();
            crafted[14..18].copy_from_slice(&bad_val.to_bits().to_le_bytes());
            assert_eq!(
                NetPacket::decode(&crafted),
                Err(NetCodecError::NonFiniteFloat)
            );

            let mut crafted_yaw = packets[1].encode().unwrap();
            let last = crafted_yaw.len() - 4;
            crafted_yaw[last..].copy_from_slice(&bad_val.to_bits().to_le_bytes());
            assert_eq!(
                NetPacket::decode(&crafted_yaw),
                Err(NetCodecError::NonFiniteFloat)
            );
        }
    }

    #[test]
    fn snapshot_ring_interpolates_smoothly_and_clamps_bounds() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let mut ring = SnapshotRing::default();
        assert_eq!(ring.interpolate(0.0), None);

        // Insert out of order to verify tick-sorted ordering.
        ring.push(make_snapshot(20, [20.0, 0.0, 2.0], 0.4));
        ring.push(make_snapshot(10, [10.0, 0.0, 1.0], 0.2));
        ring.push(make_snapshot(30, [30.0, 0.0, 3.0], 0.6));
        assert_eq!(ring.len(), 3);

        // Clamps at oldest & newest bounds.
        assert_eq!(ring.interpolate(5.0), Some(([10.0, 0.0, 1.0], 0.2)));
        assert_eq!(ring.interpolate(-100.0), Some(([10.0, 0.0, 1.0], 0.2)));
        assert_eq!(ring.interpolate(35.0), Some(([30.0, 0.0, 3.0], 0.6)));

        // Midpoint between ticks 10 and 20.
        let (pos, yaw) = ring.interpolate(15.0).expect("bracketed");
        assert!((pos[0] - 15.0).abs() < 1e-4, "pos={pos:?}");
        assert!((pos[2] - 1.5).abs() < 1e-4, "pos={pos:?}");
        assert!((yaw - 0.3).abs() < 1e-4, "yaw={yaw}");

        // Deduplicate/update an existing tick without growing length.
        ring.push(make_snapshot(20, [22.0, 0.0, 2.0], 0.4));
        assert_eq!(ring.len(), 3);
        let (pos20, _) = ring.interpolate(20.0).unwrap();
        assert_eq!(pos20[0], 22.0);

        // Shortest-angle yaw wrap: 170 deg -> -170 deg goes through 180 deg, not 0 deg.
        let deg = std::f32::consts::PI / 180.0;
        let mut yaw_ring = SnapshotRing::default();
        yaw_ring.push(make_snapshot(100, [0.0; 3], 170.0 * deg));
        yaw_ring.push(make_snapshot(200, [10.0; 3], -170.0 * deg));
        let (_, mid_yaw) = yaw_ring.interpolate(150.0).unwrap();
        assert!(
            (mid_yaw.cos() - (-1.0)).abs() < 1e-4,
            "expected shortest arc through PI, got cos(yaw)={}",
            mid_yaw.cos()
        );
        assert!(mid_yaw.sin().abs() < 1e-3);

        // Capacity eviction: only newest 32 retained.
        let mut bounded = SnapshotRing::default();
        for tick in 1..=40u64 {
            bounded.push(make_snapshot(tick, [tick as f32, 0.0, 0.0], 0.0));
        }
        assert_eq!(bounded.len(), SNAPSHOT_RING_CAPACITY);
        let (oldest, _) = bounded.interpolate(0.0).unwrap();
        assert_eq!(oldest[0], 9.0);
        let (newest, _) = bounded.interpolate(1000.0).unwrap();
        assert_eq!(newest[0], 40.0);
    }

    #[test]
    fn client_prediction_reconciles_server_correction_and_replays_unacked() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let mut predictor = ClientPredictor::default();
        assert_eq!(predictor.predicted_pos(), [0.0, 0.0, 0.0]);

        let cmd1 = ClientInputCmd {
            client_id: 1,
            seq: 1,
            move_xz: [1.0, 0.0],
            dt: 0.5,
        };
        let cmd2 = ClientInputCmd {
            client_id: 1,
            seq: 2,
            move_xz: [1.0, 0.0],
            dt: 0.5,
        };
        let cmd3 = ClientInputCmd {
            client_id: 1,
            seq: 3,
            move_xz: [0.0, 1.0],
            dt: 0.5,
        };
        predictor.record_input(cmd1);
        predictor.record_input(cmd2);
        predictor.record_input(cmd3);
        // speed=6.0, dt=0.5 -> 3.0 units per input along axis.
        assert_eq!(predictor.predicted_pos(), [6.0, 0.0, 3.0]);
        assert_eq!(predictor.pending_count(), 3);

        // Server acked seq 1 at authoritative pos x=2.0 (correction of -1 on base),
        // unacked seq 2 (+3 x) and seq 3 (+3 z) must replay on top of auth_pos.
        let (corrected, pos) = predictor.reconcile([2.0, 0.0, 0.0], 1, MOVE_SPEED);
        assert!(corrected, "expected divergence from predicted [6,0,3]");
        assert_eq!(pos, [5.0, 0.0, 3.0]);
        assert_eq!(predictor.pending_count(), 2);
        assert_eq!(predictor.predicted_pos(), [5.0, 0.0, 3.0]);

        // Reconcile with exact server state acking everything -> no correction.
        let (corrected2, pos2) = predictor.reconcile([5.0, 0.0, 3.0], 3, MOVE_SPEED);
        assert!(!corrected2);
        assert_eq!(pos2, [5.0, 0.0, 3.0]);
        assert_eq!(predictor.pending_count(), 0);

        // Unacked queue is capped at 64 entries.
        for seq in 10..80u32 {
            predictor.record_input(ClientInputCmd {
                client_id: 1,
                seq,
                move_xz: [0.0, 0.0],
                dt: INPUT_DT,
            });
        }
        assert_eq!(predictor.pending_count(), MAX_PENDING_INPUTS);
    }

    #[test]
    fn udp_loopback_socket_roundtrips_snapshot_packet() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let server = UdpSocket::bind("127.0.0.1:0").expect("bind server udp");
        let client = UdpSocket::bind("127.0.0.1:0").expect("bind client udp");
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set timeout");
        let server_addr = server.local_addr().expect("server addr");
        assert_ne!(server_addr.port(), 0);

        let pkt = NetPacket::ServerSnapshot {
            server_tick: 77,
            net_id: 9,
            last_ack_seq: 21,
            pos: [4.0, 5.0, 6.0],
            yaw: 1.25,
        };
        let encoded = pkt.encode().unwrap();
        let sent = client
            .send_to(&encoded, server_addr)
            .expect("send udp datagram");
        assert_eq!(sent, encoded.len());

        let mut buf = [0u8; 256];
        let (n, peer) = server.recv_from(&mut buf).expect("recv udp datagram");
        assert_eq!(peer, client.local_addr().unwrap());
        let decoded = NetPacket::decode(&buf[..n]).expect("decode udp payload");
        assert_eq!(decoded, pkt);

        // Runtime's own optional socket is non-blocking and bound to loopback if present.
        let runtime = NetRuntime::default();
        if runtime.socket.is_some() {
            assert_ne!(runtime.udp_bound_port, 0);
        }
    }

    #[test]
    fn ecs_netcode_system_replicates_transform_and_unloads_cleanly() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        // Ensure clean state before load.
        NET_RUNTIME.lock().unwrap_or_else(|e| e.into_inner()).take();

        let vt = static_vtable();
        assert_eq!(vt.abi_version, PLUGIN_ABI_VERSION);
        assert_eq!(vt.abi_canary, PLUGIN_ABI_CANARY);
        unsafe { assert_eq!((vt.name)().as_str(), "plugin_netcode") };
        assert!(!unsafe { (vt.sdk_id)().as_str() }.is_empty());
        assert_eq!((vt.vtable_probe)(42), default_vtable_probe(42));

        let mut world = World::new();
        (vt.on_load)(&mut world);
        {
            let guard = NET_RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
            assert!(guard.is_some());
        }

        let server_entity = world
            .spawn((
                Transform3D {
                    translation: [1.0, 0.0, 2.0],
                    rotation_deg: [0.0, 0.0, 0.0],
                    scale: [1.0, 1.0, 1.0],
                    visible: true,
                },
                NetReplicated {
                    net_id: 1,
                    owner_client: 1,
                    authority: true,
                    last_ack_seq: 0,
                    interp_pos: [1.0, 0.0, 2.0],
                    interp_yaw: 0.0,
                },
            ))
            .id();
        let proxy_entity = world
            .spawn((
                Transform3D {
                    translation: [100.0, 0.0, 100.0],
                    rotation_deg: [0.0, 0.0, 0.0],
                    scale: [1.0, 1.0, 1.0],
                    visible: true,
                },
                NetReplicated {
                    net_id: 2,
                    owner_client: 2,
                    authority: false,
                    last_ack_seq: 0,
                    interp_pos: [100.0, 0.0, 100.0],
                    interp_yaw: 0.0,
                },
            ))
            .id();

        let mut schedule = Schedule::default();
        (vt.register_systems)(&mut schedule);

        {
            let mut metrics = world.resource_mut::<NetcodeMetrics>();
            metrics.pending_input_seq = 10;
            metrics.pending_input_move = [1.0, 0.5];
        }
        schedule.run(&mut world);

        {
            let metrics = world.resource::<NetcodeMetrics>();
            assert_eq!(metrics.server_tick, 1);
            assert_eq!(metrics.replicated_entities, 2);
            assert!(metrics.packets_sent >= 2);
            assert_eq!(metrics.packets_sent, metrics.packets_received);
        }

        let server_pos = world.entity(server_entity).get::<Transform3D>().unwrap().translation;
        // dt = 1/60, speed = 6 -> dx = 0.1, dz = 0.05
        assert!((server_pos[0] - 1.1).abs() < 1e-4, "server_pos={server_pos:?}");
        assert!((server_pos[2] - 2.05).abs() < 1e-4, "server_pos={server_pos:?}");
        let server_net = world.entity(server_entity).get::<NetReplicated>().unwrap();
        assert_eq!(server_net.last_ack_seq, 10);
        assert!((server_net.interp_pos[0] - server_pos[0]).abs() < 1e-5);
        assert!((server_net.interp_pos[2] - server_pos[2]).abs() < 1e-5);

        let proxy_net = world.entity(proxy_entity).get::<NetReplicated>().unwrap();
        assert_eq!(proxy_net.last_ack_seq, 10);
        assert!(proxy_net.interp_pos[0] < 50.0);

        // Second tick with advanced input sequence continues ticking cleanly.
        world.resource_mut::<NetcodeMetrics>().pending_input_seq = 11;
        schedule.run(&mut world);
        let metrics = world.resource::<NetcodeMetrics>();
        assert_eq!(metrics.server_tick, 2);
        assert_eq!(metrics.replicated_entities, 2);

        (vt.on_unload)(&mut world);
        assert!(
            NET_RUNTIME
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none(),
            "NET_RUNTIME must be dropped on unload"
        );
    }
}
