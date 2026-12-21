//! Connection epochs belong to the host. The room epoch in wire v1 is
//! independent and is never rewritten when the browser switches transports.

use crate::platform::SessionTransport;
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    WebTransport,
    WebSocket,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outbound {
    pub epoch: u32,
    pub route: Route,
    pub reliable: bool,
    pub bytes: Vec<u8>,
}

const REDUNDANCY: usize = 3;
const PREFIX: usize = 24;
const SAMPLE: usize = 8;
const WINDOW: usize = 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Source {
    room_epoch: [u8; 4],
    seat: [u8; 2],
    generation: [u8; 4],
}

struct Input<'a> {
    source: Source,
    tick: u64,
    samples: &'a [u8],
}

impl<'a> Input<'a> {
    /// Inspect only the wire v1 input envelope. Other packets remain opaque.
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        if !bytes.starts_with(&[1, 1]) || bytes.len() < PREFIX {
            return None;
        }
        let count = usize::from(bytes[18]);
        let tick = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
        if !(1..=4).contains(&count)
            || tick < count as u64
            || bytes.len() != PREFIX + SAMPLE * count
            || bytes[19] != 0
            || usize::from(u16::from_le_bytes([bytes[2], bytes[3]])) != bytes.len()
            || u16::from_le_bytes([bytes[16], bytes[17]]) >= 1024
            || bytes[20..24] == [0; 4]
            || bytes[PREFIX..]
                .chunks_exact(SAMPLE)
                .any(|s| s[2..6].contains(&128))
        {
            return None;
        }
        Some(Self {
            source: Source {
                room_epoch: bytes[4..8].try_into().ok()?,
                seat: bytes[16..18].try_into().ok()?,
                generation: bytes[20..24].try_into().ok()?,
            },
            tick,
            samples: &bytes[PREFIX..],
        })
    }
}

fn set_count(packet: &mut [u8], tick: u64) {
    let len = packet.len();
    packet[2..4].copy_from_slice(&(len as u16).to_le_bytes());
    packet[8..16].copy_from_slice(&tick.to_le_bytes());
    packet[18] = ((len - PREFIX) / SAMPLE) as u8;
}

struct Session {
    epoch: u32,
    route: Route,
    previous: Vec<u8>,
    seen: VecDeque<(Source, u64, u16)>,
    inbound: VecDeque<Vec<u8>>,
    outbound: VecDeque<Outbound>,
}

impl Session {
    fn failover(&mut self, epoch: u32) -> Option<u32> {
        if epoch != self.epoch || self.route != Route::WebTransport {
            return None;
        }
        self.epoch = epoch.checked_add(1)?;
        self.route = Route::WebSocket;
        self.inbound.clear();
        self.outbound.clear();
        Some(self.epoch)
    }

    fn accept(&mut self, source: Source, tick: u64, seq: u16) -> bool {
        let key = (source, tick, seq);
        if self.seen.contains(&key) {
            return false;
        }
        if self.seen.len() == WINDOW {
            self.seen.pop_front();
        }
        self.seen.push_back(key);
        true
    }

    fn receive(&mut self, epoch: u32, bytes: Vec<u8>) {
        if epoch == self.epoch {
            self.inbound.push_back(bytes);
        }
    }

    /// Only remember samples actually delivered at a frame boundary. Failover
    /// may discard an unpolled packet before its replacement arrives.
    fn deliver(&mut self, bytes: Vec<u8>, out: &mut Vec<(u32, Vec<u8>)>) {
        let Some(input) = Input::parse(&bytes) else {
            if !bytes.starts_with(&[1, 1]) {
                out.push((self.epoch, bytes));
            }
            return;
        };
        for (offset, sample) in input.samples.chunks_exact(SAMPLE).enumerate().rev() {
            let tick = input.tick - offset as u64;
            let seq = u16::from_le_bytes([sample[6], sample[7]]);
            if self.accept(input.source, tick, seq) {
                let mut packet = bytes[..PREFIX].to_vec();
                packet.extend_from_slice(sample);
                set_count(&mut packet, tick);
                out.push((self.epoch, packet));
            }
        }
    }

    fn packet(&mut self, bytes: &[u8], reliable: bool) -> Outbound {
        let mut packet = bytes.to_vec();
        if let Some(input) = Input::parse(bytes) {
            if let Some(last) = Input::parse(&self.previous) {
                if input.source == last.source && input.tick - 1 == last.tick {
                    let skip = input.samples.len() - SAMPLE;
                    let end = last.samples.len().min((REDUNDANCY - 1) * SAMPLE);
                    if skip < end {
                        packet.extend_from_slice(&last.samples[skip..end]);
                        set_count(&mut packet, input.tick);
                    }
                }
            }
            self.previous.clone_from(&packet);
        }
        Outbound {
            epoch: self.epoch,
            route: self.route,
            reliable,
            bytes: packet,
        }
    }
}

pub struct WebSessionTransport {
    session: Rc<RefCell<Session>>,
    #[cfg(target_arch = "wasm32")]
    link: Option<browser::Link>,
}

impl WebSessionTransport {
    pub fn new(epoch: u32) -> Self {
        Self {
            session: Rc::new(RefCell::new(Session {
                epoch,
                route: Route::WebTransport,
                previous: Vec::new(),
                seen: VecDeque::new(),
                inbound: VecDeque::new(),
                outbound: VecDeque::new(),
            })),
            #[cfg(target_arch = "wasm32")]
            link: None,
        }
    }

    pub fn route(&self) -> Route {
        self.session.borrow().route
    }

    pub fn epoch(&self) -> u32 {
        self.session.borrow().epoch
    }

    pub fn failover(&mut self, epoch: u32) -> Option<u32> {
        #[cfg(target_arch = "wasm32")]
        if let Some(link) = &self.link {
            if self.epoch() != epoch || self.route() != Route::WebTransport {
                return None;
            }
            link.fallback();
            return (self.route() == Route::WebSocket).then(|| self.epoch());
        }
        self.session.borrow_mut().failover(epoch)
    }

    pub fn receive_packet(&mut self, epoch: u32, bytes: Vec<u8>) {
        self.session.borrow_mut().receive(epoch, bytes);
    }

    pub fn next_outbound(&mut self) -> Option<Outbound> {
        self.session.borrow_mut().outbound.pop_front()
    }

    pub fn send_reliable(&mut self, epoch: u32, bytes: &[u8]) {
        self.send_packet(epoch, bytes, true);
    }

    fn send_packet(&mut self, epoch: u32, bytes: &[u8], reliable: bool) {
        if self.epoch() != epoch {
            return;
        }
        let packet = self.session.borrow_mut().packet(bytes, reliable);
        #[cfg(target_arch = "wasm32")]
        if let Some(link) = &self.link {
            link.send(
                epoch,
                js_sys::Uint8Array::from(packet.bytes.as_slice()),
                reliable,
            );
            return;
        }
        self.session.borrow_mut().outbound.push_back(packet);
    }
}

impl SessionTransport for WebSessionTransport {
    fn send(&mut self, epoch: u32, bytes: &[u8]) {
        self.send_packet(epoch, bytes, false);
    }

    fn poll(&mut self, out: &mut Vec<(u32, Vec<u8>)>) {
        let mut session = self.session.borrow_mut();
        while let Some(bytes) = session.inbound.pop_front() {
            session.deliver(bytes, out);
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::*;
    use crate::platform::{web::unavailable, PlatformError};
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen(inline_js = "
        export function endpoint(name) {
            return document.documentElement.dataset[name];
        }
        export class Link {
            constructor(url, socket, epoch, receive, failover) {
                this.epoch = epoch;
                this.receive = receive;
                this.fallback = () => {
                    if (this.closed || this.epoch !== epoch) return;
                    const next = failover(epoch);
                    if (next === undefined) return;
                    this.epoch = next;
                    this.transport?.close();
                    const ws = this.ws = new WebSocket(socket);
                    ws.binaryType = 'arraybuffer';
                    ws.onmessage = e => {
                        if (e.data instanceof ArrayBuffer) receive(next, new Uint8Array(e.data));
                    };
                };
                this.start(url, epoch).catch(this.fallback);
            }
            async start(url, epoch) {
                const wt = this.transport = new WebTransport(url);
                wt.closed.then(this.fallback, this.fallback);
                await wt.ready;
                this.writer = wt.datagrams.writable.getWriter();
                const read = async (readable, stream) => {
                    const reader = readable.getReader();
                    for (;;) {
                        const {done, value} = await reader.read();
                        if (done) return;
                        if (!stream) this.receive(epoch, value);
                        else {
                            const packet = await new Response(value).arrayBuffer();
                            this.receive(epoch, new Uint8Array(packet));
                        }
                    }
                };
                await Promise.all([read(wt.datagrams.readable, false),
                    read(wt.incomingUnidirectionalStreams, true)]);
            }
            async send(epoch, bytes, reliable) {
                try {
                    if (this.closed || epoch !== this.epoch) return;
                    if (this.ws) {
                        if (this.ws.readyState === WebSocket.CONNECTING)
                            this.ws.addEventListener('open', () => this.ws.send(bytes), {once:true});
                        else if (this.ws.readyState === WebSocket.OPEN) this.ws.send(bytes);
                        return;
                    }
                    await this.transport.ready;
                    if (epoch !== this.epoch || this.closed) return;
                    if (reliable) {
                        const stream = await this.transport.createUnidirectionalStream();
                        const writer = stream.getWriter();
                        await writer.write(bytes);
                        await writer.close();
                    } else await this.writer.write(bytes);
                } catch { this.fallback(); }
            }
            close() {
                this.closed = true;
                this.ws?.close();
                this.transport?.close();
            }
        }
    ")]
    extern "C" {
        pub type Link;
        fn endpoint(name: &str) -> Option<String>;
        #[wasm_bindgen(constructor, catch)]
        fn new(
            url: &str,
            socket: &str,
            epoch: u32,
            receive: JsValue,
            failover: JsValue,
        ) -> Result<Link, JsValue>;
        #[wasm_bindgen(method)]
        pub(super) fn send(this: &Link, epoch: u32, bytes: js_sys::Uint8Array, reliable: bool);
        #[wasm_bindgen(method, structural)]
        pub(super) fn fallback(this: &Link);
        #[wasm_bindgen(method)]
        fn close(this: &Link);
    }

    impl Drop for WebSessionTransport {
        fn drop(&mut self) {
            if let Some(link) = &self.link {
                link.close();
            }
        }
    }

    impl WebSessionTransport {
        pub fn connect(url: &str, socket: &str, epoch: u32) -> Result<Self, PlatformError> {
            let mut transport = Self::new(epoch);
            let rx = transport.session.clone();
            let tx = transport.session.clone();
            let receive = Closure::<dyn Fn(u32, js_sys::Uint8Array)>::new(
                move |epoch, bytes: js_sys::Uint8Array| {
                    rx.borrow_mut().receive(epoch, bytes.to_vec());
                },
            );
            let fail = Closure::<dyn Fn(u32) -> Option<u32>>::new(move |epoch| {
                tx.borrow_mut().failover(epoch)
            });
            transport.link = Some(
                Link::new(
                    url,
                    socket,
                    epoch,
                    receive.into_js_value(),
                    fail.into_js_value(),
                )
                .map_err(unavailable)?,
            );
            Ok(transport)
        }

        pub fn from_document() -> Result<Self, PlatformError> {
            let url = endpoint("webTransport")
                .ok_or_else(|| PlatformError::Unavailable("data-web-transport".into()))?;
            let ws = endpoint("webSocket")
                .ok_or_else(|| PlatformError::Unavailable("data-web-socket".into()))?;
            Self::connect(&url, &ws, 1)
        }
    }
}
