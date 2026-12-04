//! Tests against the real binary over a real socket: interoperability with
//! libwayland, and behaviour towards clients that misbehave.

use std::any::Any;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use oriel::render::format;
use protocols::color_management_v1::client::{WpColorManagerV1, WpImageDescriptionV1};
use protocols::color_management_v1::wp_color_manager_v1::{
    Primaries, RenderIntent, TransferFunction,
};
use protocols::color_representation_v1::client::WpColorRepresentationManagerV1;
use protocols::color_representation_v1::wp_color_representation_surface_v1::{Coefficients, Range};
use protocols::ext_background_effect_v1::client::ExtBackgroundEffectManagerV1;
use protocols::ext_foreign_toplevel_list_v1::client::{
    Event as ToplevelEvent, ExtForeignToplevelListV1, ext_foreign_toplevel_list_v1 as toplevel_list,
};
use protocols::ext_image_capture_source_v1::client::{
    ExtForeignToplevelImageCaptureSourceManagerV1, ExtOutputImageCaptureSourceManagerV1,
};
use protocols::ext_image_copy_capture_v1::client::{
    Event as CaptureEvent, ExtImageCopyCaptureManagerV1, ext_image_copy_capture_frame_v1 as frame,
    ext_image_copy_capture_session_v1 as capture_session,
};
use protocols::ext_image_copy_capture_v1::ext_image_copy_capture_manager_v1::Options;
use protocols::linux_dmabuf::client::{
    Event as DmabufEvent, ZwpLinuxDmabufV1, zwp_linux_buffer_params_v1 as buffer_params,
    zwp_linux_dmabuf_feedback_v1 as dmabuf_feedback,
};
use protocols::linux_dmabuf::zwp_linux_buffer_params_v1::Error as ParamsError;
use protocols::linux_dmabuf::zwp_linux_buffer_params_v1::Flags;
use protocols::linux_dmabuf::zwp_linux_dmabuf_feedback_v1::TrancheFlags;
use protocols::linux_drm_syncobj_v1::client::{
    WpLinuxDrmSyncobjManagerV1, WpLinuxDrmSyncobjTimelineV1,
};
use protocols::linux_drm_syncobj_v1::wp_linux_drm_syncobj_manager_v1;
use protocols::linux_drm_syncobj_v1::wp_linux_drm_syncobj_surface_v1::Error as WpLinuxDrmSyncobjSurfaceError;
use protocols::security_context_v1::client::WpSecurityContextManagerV1;
use protocols::single_pixel_buffer_v1::client::WpSinglePixelBufferManagerV1;
use protocols::viewporter::client::WpViewporter;
use protocols::wayland::client::{
    Event, WlBuffer, WlCompositor, WlDisplay, WlOutput, WlRegistry, WlShm, WlSubcompositor,
    WlSurface, wl_callback, wl_registry,
};
use protocols::wayland::wl_shm::Format;
use protocols::wlr_layer_shell_v1::client::{
    Event as LayerEvent, ZwlrLayerShellV1, zwlr_layer_surface_v1 as layer_surface,
};
use protocols::wlr_layer_shell_v1::zwlr_layer_shell_v1::Layer;
use protocols::xdg_shell::client::{Event as XdgEvent, XdgWmBase, xdg_surface};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{MemfdFlags, memfd_create};
use serde_json::{Value, json};
use wire::{Connection, ConnectionError, ProxyType};

/// A compositor process with its own runtime directory.
struct Compositor {
    child: Child,
    dir: PathBuf,
    socket: String,
}

impl Compositor {
    /// `name` keeps the runtime directories of concurrently running tests
    /// apart; it has to be short, socket paths are limited to 107 bytes.
    fn start(name: &str, wire_log: bool) -> Self {
        Self::start_with(name, wire_log, &[], &[])
    }

    /// The same with files, each a name and what is in it, put where the
    /// compositor runs, and with more arguments, which may name them.
    fn start_with(name: &str, wire_log: bool, files: &[(&str, &str)], args: &[&str]) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        for (file, text) in files {
            fs::write(dir.join(file), text).unwrap();
        }
        let mut command = Command::new(env!("CARGO_BIN_EXE_oriel"));
        command.args(args);
        // Not a window on the desktop the tests happen to run in.
        command.args(["--backend", "headless"]);
        command
            // Away from the repository and what may be lying there.
            .current_dir(&dir)
            .env("XDG_RUNTIME_DIR", &dir)
            // As though it were started by a program that was handed a
            // connection of its own, which is none to this compositor:
            // what it starts is not to be left with it.
            .env("WAYLAND_SOCKET", "52")
            .env_remove("WAYLAND_DEBUG")
            .stdout(Stdio::piped())
            .stderr(File::create(dir.join("stderr")).unwrap());
        if wire_log {
            command.env("WAYLAND_DEBUG", "server");
        }
        let mut child = command.spawn().unwrap();
        // The socket name is printed once the socket is listening.
        let mut socket = String::new();
        let stdout = child.stdout.take().unwrap();
        BufReader::new(stdout).read_line(&mut socket).unwrap();
        let socket = socket.trim().to_string();
        assert!(!socket.is_empty(), "the compositor did not start");
        Self { child, dir, socket }
    }

    fn connect(&self) -> UnixStream {
        UnixStream::connect(self.dir.join(&self.socket)).unwrap()
    }

    fn client(&self) -> TestClient {
        TestClient::new(self.connect())
    }

    fn stderr(&self) -> String {
        fs::read_to_string(self.dir.join("stderr")).unwrap()
    }

    /// Resident memory of the process in KiB.
    fn memory_kib(&self) -> u64 {
        let status = fs::read_to_string(format!("/proc/{}/status", self.child.id())).unwrap();
        let line = status.lines().find(|line| line.starts_with("VmRSS:"));
        let value = line.unwrap().split_whitespace().nth(1).unwrap();
        value.parse().unwrap()
    }

    fn is_running(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }
}

impl Drop for Compositor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A well-behaved client built on the generated client code.
struct TestClient {
    stream: UnixStream,
    conn: Connection,
    display: WlDisplay,
    /// What arrived of other protocols, which `roundtrip` does not return.
    captures: Vec<CaptureEvent>,
    windows: Vec<XdgEvent>,
    toplevels: Vec<ToplevelEvent>,
    dmabufs: Vec<DmabufEvent>,
    layers: Vec<LayerEvent>,
}

impl TestClient {
    fn new(stream: UnixStream) -> Self {
        let conn = Connection::new();
        conn.set_debug(false);
        let display = WlDisplay::from_proxy(conn.display());
        Self {
            stream,
            conn,
            display,
            captures: Vec::new(),
            windows: Vec::new(),
            toplevels: Vec::new(),
            dmabufs: Vec::new(),
            layers: Vec::new(),
        }
    }

    /// Sends everything queued plus a `sync`, and returns the events that
    /// arrive before the `sync` completes. Panics after `timeout`.
    fn roundtrip(&mut self, timeout: Duration) -> Vec<Event> {
        let deadline = Instant::now() + timeout;
        let callback = self.display.sync();
        let mut events = Vec::new();
        loop {
            self.exchange(deadline, "answer");
            while let Some(raw) = self.conn.next_event().unwrap() {
                let Some(event) = Event::decode(&raw).unwrap() else {
                    self.captures.extend(CaptureEvent::decode(&raw).unwrap());
                    self.windows.extend(XdgEvent::decode(&raw).unwrap());
                    self.toplevels.extend(ToplevelEvent::decode(&raw).unwrap());
                    self.dmabufs.extend(DmabufEvent::decode(&raw).unwrap());
                    self.layers.extend(LayerEvent::decode(&raw).unwrap());
                    continue;
                };
                match event {
                    Event::WlCallback(done, wl_callback::Event::Done { .. })
                        if done == callback =>
                    {
                        return events;
                    }
                    event => events.push(event),
                }
            }
        }
    }

    /// Sends everything queued and returns the protocol error that
    /// comes of it, as (object id, code). Panics after `timeout`.
    fn protocol_error(&mut self, timeout: Duration) -> (u32, u32) {
        let deadline = Instant::now() + timeout;
        loop {
            self.exchange(deadline, "protocol error");
            loop {
                match self.conn.next_event() {
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(ConnectionError::Protocol(error)) => {
                        return (error.object_id, error.code);
                    }
                    Err(err) => panic!("{err}"),
                }
            }
        }
    }

    /// Sends everything queued and takes in what the compositor has
    /// sent once it has sent anything. Panics at `deadline`, for want of
    /// what was waited for.
    fn exchange(&mut self, deadline: Instant, wanted: &str) {
        let wait = |stream: &UnixStream, flags| {
            let left = deadline.saturating_duration_since(Instant::now());
            let left = Timespec::try_from(left).unwrap();
            let ready = poll(&mut [PollFd::new(stream, flags)], Some(&left)).unwrap();
            assert!(ready > 0, "no {wanted} from the compositor in time");
        };
        loop {
            while !self.conn.flush(&self.stream).unwrap() {
                wait(&self.stream, PollFlags::OUT);
            }
            wait(&self.stream, PollFlags::IN);
            match self.conn.recv(&self.stream) {
                Ok(0) => panic!("the compositor closed the connection"),
                Ok(_) => return,
                Err(err) if err.kind() == ErrorKind::WouldBlock => {}
                Err(err) => panic!("read failed: {err}"),
            }
        }
    }
}

/// `count` `wl_display.sync` requests, each reusing object id 2. Every one
/// is answered with 24 bytes.
fn sync_requests(count: usize) -> Vec<u8> {
    let request: Vec<u8> = [1u32, (12 << 16), 2]
        .iter()
        .flat_map(|word| word.to_ne_bytes())
        .collect();
    request.repeat(count)
}

/// Splits one side of a libwayland-style wire log into what that side sent
/// and what it received, without timestamps and queue or client tags.
fn wire_log(log: &str) -> (Vec<String>, Vec<String>) {
    let mut sent = Vec::new();
    let mut received = Vec::new();
    for line in log.lines().filter(|line| line.starts_with('[')) {
        let mut rest = line.split_once("] ").unwrap().1;
        if rest.starts_with('{') {
            rest = rest.split_once("} ").unwrap().1;
        }
        // libwayland before 1.23 wrote `wl_display@1`, and it prints the
        // number of a file descriptor, which differs between processes.
        let normalize = |message: &str| {
            let mut out = String::new();
            for (index, piece) in message.replace('@', "#").split("fd ").enumerate() {
                if index > 0 {
                    out.push_str("fd");
                }
                let digits = if index > 0 {
                    piece.chars().take_while(char::is_ascii_digit).count()
                } else {
                    0
                };
                out.push_str(&piece[digits..]);
            }
            out
        };
        match rest.strip_prefix(" -> ") {
            Some(message) => sent.push(normalize(message)),
            None => received.push(normalize(rest)),
        }
    }
    (sent, received)
}

/// Events on `wl_display` are dispatched from a queue of their own by
/// libwayland, so only the order within each group is comparable.
fn split_display(messages: Vec<String>) -> (Vec<String>, Vec<String>) {
    messages
        .into_iter()
        .partition(|message| message.starts_with("wl_display#"))
}

#[test]
fn wayland_info_completes_and_both_sides_log_the_same_conversation() {
    let compositor = Compositor::start("info", true);
    let output = Command::new("wayland-info")
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", &compositor.dir)
        .env("WAYLAND_DISPLAY", &compositor.socket)
        .env("WAYLAND_DEBUG", "client")
        .output();
    let output = match output {
        Ok(output) => output,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            eprintln!("wayland-info is not installed, skipping");
            return;
        }
        Err(err) => panic!("wayland-info: {err}"),
    };
    let listing = String::from_utf8_lossy(&output.stdout);
    let client_log = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{listing}\n{client_log}");
    let line = |interface: &str| {
        let found = listing.lines().find(|line| line.contains(interface));
        found.unwrap_or_else(|| panic!("{interface} is not listed:\n{listing}"))
    };
    assert!(line("'wl_compositor'").contains("version:  6"), "{listing}");
    assert!(line("'wl_output'").contains("version:  4"), "{listing}");
    assert!(listing.contains("name: HEADLESS-1"), "{listing}");
    assert!(listing.contains("width: 1280 px, height: 800 px"));

    // What the client queues after its last round trip may never be sent:
    // it disconnects without flushing. Everything up to that round trip
    // must have arrived, in the same order.
    let (client_sent, client_received) = wire_log(&client_log);
    let is_sync = |message: &String| message.starts_with("wl_display#1.sync");
    let flushed = client_sent.iter().rposition(is_sync).expect("a round trip") + 1;
    // The compositor logs a request when it has handled it; give it a
    // moment to get through the last one.
    let deadline = Instant::now() + Duration::from_secs(5);
    let (server_sent, server_received) = loop {
        let (sent, received) = wire_log(&compositor.stderr());
        if received.len() >= flushed || Instant::now() > deadline {
            break (sent, received);
        }
        thread::sleep(Duration::from_millis(10));
    };
    assert!(server_received.len() >= flushed, "{server_received:?}");
    assert_eq!(
        server_received,
        client_sent[..server_received.len()],
        "requests"
    );
    // The compositor may have sent more than the client read before it left.
    let (client_display, client_other) = split_display(client_received);
    let (server_display, server_other) = split_display(server_sent);
    assert!(!client_other.is_empty());
    assert_eq!(server_other[..client_other.len()], client_other, "events");
    assert_eq!(
        server_display[..client_display.len()],
        client_display,
        "wl_display events"
    );
}

#[test]
fn a_client_that_never_reads_is_disconnected_and_nobody_else_notices() {
    let mut compositor = Compositor::start("deaf", false);
    let mut polite = compositor.client();
    polite.roundtrip(Duration::from_secs(5));
    let before = compositor.memory_kib();

    // Keeps asking and never reads the answers. The compositor may buffer
    // 4 MiB of them; this asks for 240 MiB.
    let mut deaf = compositor.connect();
    let writer = thread::spawn(move || {
        let batch = sync_requests(10_000);
        for _ in 0..1000 {
            if let Err(err) = deaf.write_all(&batch) {
                return Some(err.kind());
            }
        }
        None
    });

    // Meanwhile everyone else is served as usual.
    let mut slowest = Duration::ZERO;
    while !writer.is_finished() {
        let start = Instant::now();
        polite.roundtrip(Duration::from_secs(5));
        slowest = slowest.max(start.elapsed());
    }
    let outcome = writer.join().unwrap();
    assert!(
        matches!(
            outcome,
            Some(ErrorKind::BrokenPipe | ErrorKind::ConnectionReset)
        ),
        "the deaf client was not disconnected: {outcome:?}"
    );
    assert!(
        slowest < Duration::from_secs(1),
        "slowest answer: {slowest:?}"
    );
    polite.roundtrip(Duration::from_secs(5));
    assert!(compositor.is_running());
    let log = compositor.stderr();
    assert!(log.contains("client is not reading"), "{log}");
    let grown = compositor.memory_kib().saturating_sub(before);
    assert!(grown < 64 * 1024, "memory grew by {grown} KiB");
}

#[test]
fn flooding_clients_do_not_starve_a_polite_one() {
    let mut compositor = Compositor::start("flood", false);
    let stop = Arc::new(AtomicBool::new(false));
    let mut threads = Vec::new();
    for _ in 0..3 {
        // One thread sends requests as fast as the socket takes them, the
        // other throws the answers away.
        let mut sender = compositor.connect();
        let mut drain = sender.try_clone().unwrap();
        let stop_sending = stop.clone();
        threads.push(thread::spawn(move || {
            let batch = sync_requests(10_000);
            let mut sent = 0usize;
            while !stop_sending.load(Ordering::Relaxed) {
                sender.write_all(&batch).unwrap();
                sent += 10_000;
            }
            sender.shutdown(std::net::Shutdown::Write).unwrap();
            sent
        }));
        threads.push(thread::spawn(move || {
            let mut buf = [0u8; 65536];
            let mut answered = 0usize;
            loop {
                match drain.read(&mut buf) {
                    Ok(0) | Err(_) => return answered / 24,
                    Ok(read) => answered += read,
                }
            }
        }));
    }

    let mut polite = compositor.client();
    let mut slowest = Duration::ZERO;
    for _ in 0..200 {
        let start = Instant::now();
        let events = polite.roundtrip(Duration::from_secs(5));
        slowest = slowest.max(start.elapsed());
        assert!(events.is_empty());
    }
    stop.store(true, Ordering::Relaxed);
    let counts: Vec<usize> = threads
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();

    assert!(
        slowest < Duration::from_secs(1),
        "slowest answer: {slowest:?}"
    );
    for pair in counts.chunks(2) {
        // The flooders were really flooding, and were served, not dropped.
        assert!(pair[0] > 10_000, "only {} requests sent", pair[0]);
        assert_eq!(pair[0], pair[1], "requests sent and answered");
    }
    assert!(compositor.is_running());
}

#[test]
fn garbage_gets_a_protocol_error_and_the_compositor_carries_on() {
    let mut compositor = Compositor::start("junk", false);
    let mut junk = compositor.connect();
    junk.write_all(&[0xa5; 64]).unwrap();
    let mut answer = Vec::new();
    junk.read_to_end(&mut answer).unwrap();
    // wl_display#1.error(...), then the connection is closed.
    assert_eq!(answer[0..4], 1u32.to_ne_bytes());
    assert_eq!(
        u32::from_ne_bytes(answer[4..8].try_into().unwrap()) & 0xffff,
        0
    );

    let mut polite = compositor.client();
    let registry = polite.display.get_registry();
    let events = polite.roundtrip(Duration::from_secs(5));
    assert!(events.len() >= 2, "{events:?}");
    for event in &events {
        assert!(matches!(
            event,
            Event::WlRegistry(target, wl_registry::Event::Global { .. }) if *target == registry
        ));
    }
    assert!(compositor.is_running());
}

impl TestClient {
    /// Waits until a frame that is being captured has its answer:
    /// whether it was copied.
    fn captured(&mut self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.roundtrip(Duration::from_secs(5));
            let answer = self.captures.drain(..).find_map(|event| match event {
                CaptureEvent::ExtImageCopyCaptureFrameV1(_, frame::Event::Ready) => Some(true),
                CaptureEvent::ExtImageCopyCaptureFrameV1(_, frame::Event::Failed { .. }) => {
                    Some(false)
                }
                _ => None,
            });
            match answer {
                Some(answer) => return answer,
                None => assert!(Instant::now() < deadline, "no frame was captured"),
            }
        }
    }
}

/// A file of pixels that are all the same, and as many as were asked for.
fn pixels(count: i32, pixel: [u8; 4]) -> File {
    let file = File::from(memfd_create("pixels", MemfdFlags::CLOEXEC).unwrap());
    file.write_all_at(&pixel.repeat(count as usize), 0).unwrap();
    file
}

/// Binds the global of an interface, which is among the events of a
/// registry.
fn bind<T: ProxyType>(registry: &WlRegistry, globals: &[Event]) -> T {
    let wanted = T::interface().name;
    let name = globals.iter().find_map(|event| match event {
        Event::WlRegistry(
            _,
            wl_registry::Event::Global {
                name, interface, ..
            },
        ) if interface == wanted => Some(*name),
        _ => None,
    });
    registry.bind(name.unwrap_or_else(|| panic!("no global {wanted}")), 1)
}

#[test]
fn a_captured_frame_holds_what_the_output_shows() {
    let compositor = Compositor::start("capture", false);
    let mut client = compositor.client();
    let registry = client.display.get_registry();
    let globals = client.roundtrip(Duration::from_secs(5));
    let shm: WlShm = bind(&registry, &globals);
    let output: WlOutput = bind(&registry, &globals);
    let sources: ExtOutputImageCaptureSourceManagerV1 = bind(&registry, &globals);
    let manager: ExtImageCopyCaptureManagerV1 = bind(&registry, &globals);
    let source = sources.create_source(&output);

    // The default size of the output; every byte is one no pixel of the
    // picture has.
    let (width, height) = (1280, 800);
    let size = width * height * 4;
    let file = File::from(memfd_create("capture", MemfdFlags::CLOEXEC).unwrap());
    file.write_all_at(&vec![0xaa; size as usize], 0).unwrap();
    let pool = shm.create_pool(file.as_fd(), size);
    let buffer = pool.create_buffer(0, width, height, width * 4, Format::Xrgb8888);

    // Without the cursor there is nothing but the background, and with
    // it there is something else.
    for (options, plain) in [(Options(0), true), (Options::PAINT_CURSORS, false)] {
        let session = manager.create_session(&source, options);
        client.roundtrip(Duration::from_secs(5));
        // With a renderer, buffers on the GPU are taken too.
        let offered = client.captures.iter().any(|event| {
            let CaptureEvent::ExtImageCopyCaptureSessionV1(_, event) = event else {
                return false;
            };
            matches!(event, capture_session::Event::DmabufFormat { .. })
        });
        assert_eq!(offered, !compositor.stderr().contains("no renderer"));
        let frame = session.create_frame();
        frame.attach_buffer(&buffer);
        frame.damage_buffer(0, 0, width, height);
        frame.capture();
        let answer = client.captured();
        assert!(answer, "the capture failed");
        frame.destroy();
        session.destroy();
        if compositor.stderr().contains("no renderer") {
            eprintln!("the compositor draws nothing here, not looking at the pixels");
            return;
        }
        let mut pixels = vec![0; size as usize];
        file.read_exact_at(&mut pixels, 0).unwrap();
        // Blue first, and what stands in for alpha says opaque.
        let background = |pixel: &[u8]| {
            let near = |channel: u8, wanted: u8| channel.abs_diff(wanted) <= 1;
            near(pixel[0], 0) && near(pixel[1], 0) && near(pixel[2], 0) && pixel[3] == 255
        };
        let others = pixels.chunks_exact(4).filter(|pixel| !background(pixel));
        assert_eq!(others.count() == 0, plain, "with {options:?}");
    }
}

#[test]
fn a_captured_window_is_what_the_window_shows_and_nothing_around_it() {
    let compositor = Compositor::start("window", false);
    let mut client = compositor.client();
    let registry = client.display.get_registry();
    let globals = client.roundtrip(Duration::from_secs(5));
    let shm: WlShm = bind(&registry, &globals);
    let wl_compositor: WlCompositor = bind(&registry, &globals);
    let wm_base: XdgWmBase = bind(&registry, &globals);
    let sources: ExtForeignToplevelImageCaptureSourceManagerV1 = bind(&registry, &globals);
    let manager: ExtImageCopyCaptureManagerV1 = bind(&registry, &globals);

    // A window of one colour that is nothing like the background.
    let (width, height) = (200, 100);
    let size = width * height * 4;
    let colour = [0x10, 0x80, 0xf0, 0xff];
    let surface = wl_compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let toplevel = xdg_surface.get_toplevel();
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    let serial = client.windows.iter().find_map(|event| match event {
        XdgEvent::XdgSurface(_, xdg_surface::Event::Configure { serial }) => Some(*serial),
        _ => None,
    });
    xdg_surface.ack_configure(serial.expect("a configure"));
    let content = pixels(width * height, colour);
    let pool = shm.create_pool(content.as_fd(), size);
    let shown = pool.create_buffer(0, width, height, width * 4, Format::Argb8888);
    surface.attach(Some(&shown), 0, 0);
    surface.commit();

    let list: ExtForeignToplevelListV1 = bind(&registry, &globals);
    client.roundtrip(Duration::from_secs(5));
    let handle = client.toplevels.iter().find_map(|event| match event {
        ToplevelEvent::ExtForeignToplevelListV1(_, toplevel_list::Event::Toplevel { toplevel }) => {
            Some(toplevel.clone())
        }
        _ => None,
    });
    let source = sources.create_source(&handle.expect("a window"));
    let session = manager.create_session(&source, Options(0));
    let file = pixels(width * height, [0xaa; 4]);
    let pool = shm.create_pool(file.as_fd(), size);
    let buffer = pool.create_buffer(0, width, height, width * 4, Format::Xrgb8888);
    let frame = session.create_frame();
    frame.attach_buffer(&buffer);
    frame.damage_buffer(0, 0, width, height);
    frame.capture();
    assert!(client.captured(), "the capture failed");
    if compositor.stderr().contains("no renderer") {
        eprintln!("the compositor draws nothing here, not looking at the pixels");
        return;
    }
    let mut copied = vec![0; size as usize];
    file.read_exact_at(&mut copied, 0).unwrap();
    let others = copied.chunks_exact(4).filter(|pixel| *pixel != colour);
    assert_eq!(others.count(), 0);
    drop((toplevel, list));
}

#[test]
fn a_buffer_of_one_pixel_is_shown_in_its_colour_all_over_its_viewport() {
    let compositor = Compositor::start("pixel", false);
    let mut client = compositor.client();
    let registry = client.display.get_registry();
    let globals = client.roundtrip(Duration::from_secs(5));
    let shm: WlShm = bind(&registry, &globals);
    let wl_compositor: WlCompositor = bind(&registry, &globals);
    let wm_base: XdgWmBase = bind(&registry, &globals);
    let single: WpSinglePixelBufferManagerV1 = bind(&registry, &globals);
    let viewporter: WpViewporter = bind(&registry, &globals);
    let sources: ExtForeignToplevelImageCaptureSourceManagerV1 = bind(&registry, &globals);
    let manager: ExtImageCopyCaptureManagerV1 = bind(&registry, &globals);

    // A window of one pixel, stretched: much red, some green, little
    // blue, each as a part of all that 32 bits can say.
    let (width, height) = (200, 100);
    let size = width * height * 4;
    let surface = wl_compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let toplevel = xdg_surface.get_toplevel();
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    let serial = client.windows.iter().find_map(|event| match event {
        XdgEvent::XdgSurface(_, xdg_surface::Event::Configure { serial }) => Some(*serial),
        _ => None,
    });
    xdg_surface.ack_configure(serial.expect("a configure"));
    let shown = single.create_u32_rgba_buffer(0xf0f0_f0f0, 0x8080_8080, 0x1010_1010, u32::MAX);
    let viewport = viewporter.get_viewport(&surface);
    viewport.set_destination(width, height);
    surface.attach(Some(&shown), 0, 0);
    surface.commit();

    let list: ExtForeignToplevelListV1 = bind(&registry, &globals);
    client.roundtrip(Duration::from_secs(5));
    let handle = client.toplevels.iter().find_map(|event| match event {
        ToplevelEvent::ExtForeignToplevelListV1(_, toplevel_list::Event::Toplevel { toplevel }) => {
            Some(toplevel.clone())
        }
        _ => None,
    });
    let source = sources.create_source(&handle.expect("a window"));
    let session = manager.create_session(&source, Options(0));
    let file = pixels(width * height, [0xaa; 4]);
    let pool = shm.create_pool(file.as_fd(), size);
    let buffer = pool.create_buffer(0, width, height, width * 4, Format::Xrgb8888);
    let frame = session.create_frame();
    frame.attach_buffer(&buffer);
    frame.damage_buffer(0, 0, width, height);
    frame.capture();
    assert!(client.captured(), "the capture failed");
    if compositor.stderr().contains("no renderer") {
        eprintln!("the compositor draws nothing here, not looking at the pixels");
        return;
    }
    let mut copied = vec![0; size as usize];
    file.read_exact_at(&mut copied, 0).unwrap();
    // Blue first.
    let others = copied
        .chunks_exact(4)
        .filter(|pixel| *pixel != [0x10, 0x80, 0xf0, 0xff]);
    assert_eq!(others.count(), 0);
    drop((toplevel, list));
}

/// Shows a window whose pixels are all the same and mean what `describe`
/// makes of the colour manager, has it copied, and returns the first
/// pixel of the copy with whether all the others are like it. `None`
/// where nothing is drawn.
fn copy_of_a_window_that_says_what_its_colours_mean(
    name: &str,
    format: Format,
    pixel: &[u8],
    describe: impl Fn(&WpColorManagerV1) -> WpImageDescriptionV1,
) -> Option<([u8; 3], bool)> {
    copy_of_a_window(name, |registry, globals, surface| {
        let shm: WlShm = bind(registry, globals);
        let colors: WpColorManagerV1 = bind(registry, globals);
        let meaning = colors.get_surface(surface);
        meaning.set_image_description(&describe(&colors), RenderIntent::Perceptual);
        let content = File::from(memfd_create("pixels", MemfdFlags::CLOEXEC).unwrap());
        let all = pixel.repeat((WINDOW.0 * WINDOW.1) as usize);
        content.write_all_at(&all, 0).unwrap();
        let stride = WINDOW.0 * pixel.len() as i32;
        let pool = shm.create_pool(content.as_fd(), all.len() as i32);
        let shown = pool.create_buffer(0, WINDOW.0, WINDOW.1, stride, format);
        Some((shown, Box::new(content)))
    })
}

/// How large the window of [`copy_of_a_window`] is.
const WINDOW: (i32, i32) = (200, 100);

/// Shows a window with the buffer `show` makes for its surface, of which
/// it may say more; has the window copied, and returns the first pixel
/// of the copy with whether all the others are like it. What `show`
/// returns beside the buffer is kept until the compositor has it. `None`
/// where nothing is drawn or `show` cannot make a buffer.
fn copy_of_a_window(
    name: &str,
    show: impl Fn(&WlRegistry, &[Event], &WlSurface) -> Option<(WlBuffer, Box<dyn Any>)>,
) -> Option<([u8; 3], bool)> {
    let compositor = Compositor::start(name, false);
    let mut client = compositor.client();
    let registry = client.display.get_registry();
    let globals = client.roundtrip(Duration::from_secs(5));
    let shm: WlShm = bind(&registry, &globals);
    let wl_compositor: WlCompositor = bind(&registry, &globals);
    let wm_base: XdgWmBase = bind(&registry, &globals);
    let sources: ExtForeignToplevelImageCaptureSourceManagerV1 = bind(&registry, &globals);
    let manager: ExtImageCopyCaptureManagerV1 = bind(&registry, &globals);

    let (width, height) = WINDOW;
    let surface = wl_compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let toplevel = xdg_surface.get_toplevel();
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    let serial = client.windows.iter().find_map(|event| match event {
        XdgEvent::XdgSurface(_, xdg_surface::Event::Configure { serial }) => Some(*serial),
        _ => None,
    });
    xdg_surface.ack_configure(serial.expect("a configure"));
    if compositor.stderr().contains("no renderer") {
        eprintln!("the compositor draws nothing here, not looking at the pixels");
        return None;
    }
    let (shown, kept) = show(&registry, &globals, &surface)?;
    surface.attach(Some(&shown), 0, 0);
    surface.commit();

    let list: ExtForeignToplevelListV1 = bind(&registry, &globals);
    client.roundtrip(Duration::from_secs(5));
    let handle = client.toplevels.iter().find_map(|event| match event {
        ToplevelEvent::ExtForeignToplevelListV1(_, toplevel_list::Event::Toplevel { toplevel }) => {
            Some(toplevel.clone())
        }
        _ => None,
    });
    let source = sources.create_source(&handle.expect("a window"));
    let session = manager.create_session(&source, Options(0));
    let size = width * height * 4;
    let file = pixels(width * height, [0xaa; 4]);
    let pool = shm.create_pool(file.as_fd(), size);
    let buffer = pool.create_buffer(0, width, height, width * 4, Format::Xrgb8888);
    let frame = session.create_frame();
    frame.attach_buffer(&buffer);
    frame.damage_buffer(0, 0, width, height);
    frame.capture();
    assert!(client.captured(), "the capture failed");
    drop((toplevel, list, kept));
    let mut copied = vec![0; size as usize];
    file.read_exact_at(&mut copied, 0).unwrap();
    // Blue comes first in the copy.
    let first = [copied[2], copied[1], copied[0]];
    let alike = copied
        .chunks_exact(4)
        .all(|pixel| pixel[..3] == copied[..3]);
    Some((first, alike))
}

/// Whether a colour is plain white, or as good as.
fn white(pixel: [u8; 3]) -> bool {
    pixel.iter().all(|&channel| channel >= 252)
}

// A copy is a picture for a screen that knows nothing of HDR, where plain
// white is all there is. A window all of what is plain white in what it
// says its colours mean comes out as that, not as the numbers would be
// had it said nothing.

#[test]
fn a_window_that_says_its_colours_are_hdr_is_shown_as_what_they_mean() {
    // In HDR10 plain white, 203 candela per square metre, is a little
    // more than half of what the curve counts up to. The picture gets no
    // brighter than that.
    let hdr10 = |colors: &WpColorManagerV1| {
        let creator = colors.create_parametric_creator();
        creator.set_tf_named(TransferFunction::St2084Pq);
        creator.set_primaries_named(Primaries::Bt2020);
        creator.set_mastering_luminance(50, 203);
        creator.create()
    };
    let grey = [148, 148, 148, 255];
    let copy =
        copy_of_a_window_that_says_what_its_colours_mean("hdr8", Format::Argb8888, &grey, hdr10);
    if let Some((first, alike)) = copy {
        assert!(white(first) && alike, "{first:?}");
    }

    // The same with ten bits to a channel, red in the lowest.
    let step = 594u32;
    let packed = (3 << 30 | step << 20 | step << 10 | step).to_le_bytes();
    let format = Format::Abgr2101010;
    let copy = copy_of_a_window_that_says_what_its_colours_mean("hdr10", format, &packed, hdr10);
    if let Some((first, alike)) = copy {
        assert!(white(first) && alike, "{first:?}");
    }
}

#[test]
fn a_window_in_scrgb_is_shown_as_what_its_numbers_mean() {
    // In scRGB the numbers are the light, 1 being 80 candela per square
    // metre, with plain white at 203. A quarter of the light of plain
    // white is 0.634 then: as half-precision floating point, 0x3913.
    // Nothing says how bright such a picture gets, so its highlights are
    // brought down, which leaves what is this dark alone.
    let scrgb = |colors: &WpColorManagerV1| colors.create_windows_scrgb();
    let quarter = 0x3913u16.to_le_bytes();
    let one = 0x3c00u16.to_le_bytes();
    let pixel = [quarter, quarter, quarter, one].concat();
    let format = Format::Abgr16161616f;
    let copy = copy_of_a_window_that_says_what_its_colours_mean("scrgb", format, &pixel, scrgb);
    if let Some((first, alike)) = copy {
        // A quarter of the light is a little over half the way from black
        // to white on a screen; the number taken as it is would be more.
        let near = first.iter().all(|&channel| channel.abs_diff(136) <= 1);
        assert!(near && alike, "{first:?}");
    }
}

/// A buffer of video for the window of [`copy_of_a_window`], all of one
/// colour given as brightness and the two differences of colour: eight
/// bits to a sample, or, `deep`, ten. `None` on machines that will not
/// make one.
///
/// Nothing hands out buffers of video to a test, so one of plain
/// numbers, half again as tall as the picture, is said to be one:
/// brightness first, the colour of every four pixels below.
fn video(
    registry: &WlRegistry,
    globals: &[Event],
    deep: bool,
    [luma, blue, red]: [u16; 3],
) -> Option<(WlBuffer, Box<dyn Any>)> {
    let name = globals.iter().find_map(|event| match event {
        Event::WlRegistry(
            _,
            wl_registry::Event::Global {
                name, interface, ..
            },
        ) if interface == "zwp_linux_dmabuf_v1" => Some(*name),
        _ => None,
    })?;
    // The version from which a buffer is made without waiting.
    let dmabuf: ZwpLinuxDmabufV1 = registry.bind(name, 3);
    let mut nodes: Vec<PathBuf> = fs::read_dir("/dev/dri")
        .ok()?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.to_string_lossy().contains("renderD"))
        .collect();
    nodes.sort();
    let node = File::options().read(true).write(true).open(nodes.first()?);
    let gbm = gbm::Device::new(node.ok()?).ok()?;
    let (layout, format, bytes) = match deep {
        true => (gbm::Format::R16, &format::P010, 2),
        false => (gbm::Format::R8, &format::NV12, 1),
    };
    let (width, height) = (WINDOW.0 as u32, WINDOW.1 as u32);
    let (rows, flags) = (height * 3 / 2, gbm::BufferObjectFlags::LINEAR);
    let made = gbm.create_buffer_object::<()>(width, rows, layout, flags);
    let mut bo = made.ok()?;
    let written = bo.map_mut(0, 0, width, rows, |map| {
        let stride = map.stride() as usize;
        let buffer = map.buffer_mut();
        for y in 0..rows as usize {
            for x in 0..width as usize {
                let value = match (y < height as usize, x % 2) {
                    (true, _) => luma,
                    (false, 0) => blue,
                    (false, _) => red,
                };
                let at = y * stride + x * bytes;
                match deep {
                    // Ten bits lie in the upper end of sixteen.
                    true => buffer[at..at + 2].copy_from_slice(&(value << 6).to_le_bytes()),
                    false => buffer[at] = value as u8,
                }
            }
        }
    });
    written.ok()?;
    let fd = bo.fd().ok()?;
    let stride = bo.stride();
    let modifier: u64 = bo.modifier().into();
    let (high, low) = ((modifier >> 32) as u32, modifier as u32);
    let params = dmabuf.create_params();
    params.add(fd.as_fd(), 0, 0, stride, high, low);
    params.add(fd.as_fd(), 1, stride * height, stride, high, low);
    let buffer = params.create_immed(WINDOW.0, WINDOW.1, format.fourcc, Flags(0));
    Some((buffer, Box::new((fd, bo, gbm))))
}

/// Whether a colour is another, or as good as.
fn near(pixel: [u8; 3], wanted: [u8; 3]) -> bool {
    pixel
        .iter()
        .zip(wanted)
        .all(|(channel, wanted)| channel.abs_diff(wanted) <= 2)
}

#[test]
fn video_is_shown_by_the_matrix_its_surface_says_it_has() {
    // A dull orange, as brightness and two differences of colour.
    let colour = [120, 110, 150];
    // Nothing said: it is taken for what most video is, high definition
    // with black a little above nothing.
    let copy = copy_of_a_window("video", |registry, globals, _| {
        video(registry, globals, false, colour)
    });
    let Some((first, alike)) = copy else {
        eprintln!("no buffer of video was shown, not looking at the pixels");
        return;
    };
    assert!(near(first, [161, 113, 83]) && alike, "{first:?}");

    // The same numbers as television before high definition, using all
    // of their range, are another colour.
    let copy = copy_of_a_window("video601", |registry, globals, surface| {
        let manager: WpColorRepresentationManagerV1 = bind(registry, globals);
        let reading = manager.get_surface(surface);
        reading.set_coefficients_and_range(Coefficients::Bt601, Range::Full);
        video(registry, globals, false, colour)
    });
    let (first, alike) = copy.expect("what was shown once is shown again");
    assert!(near(first, [151, 110, 88]) && alike, "{first:?}");
}

#[test]
fn hdr_video_is_shown_as_what_it_means() {
    // What a decoder makes of HDR10: ten bits, the matrix of BT.2020,
    // black a little above nothing. All of it is plain white, 203
    // candela per square metre, which the curve puts at 0.58 of the way:
    // 573 of the steps brightness has, with no colour to it.
    let copy = copy_of_a_window("videohdr", |registry, globals, surface| {
        let manager: WpColorRepresentationManagerV1 = bind(registry, globals);
        let reading = manager.get_surface(surface);
        reading.set_coefficients_and_range(Coefficients::Bt2020, Range::Limited);
        let colors: WpColorManagerV1 = bind(registry, globals);
        let creator = colors.create_parametric_creator();
        creator.set_tf_named(TransferFunction::St2084Pq);
        creator.set_primaries_named(Primaries::Bt2020);
        creator.set_mastering_luminance(50, 203);
        let meaning = colors.get_surface(surface);
        meaning.set_image_description(&creator.create(), RenderIntent::Perceptual);
        video(registry, globals, true, [573, 512, 512])
    });
    let Some((first, alike)) = copy else {
        eprintln!("no buffer of video was shown, not looking at the pixels");
        return;
    };
    // On a screen that knows nothing of HDR, plain white is all there is.
    assert!(white(first) && alike, "{first:?}");
}

#[test]
fn a_desktop_that_is_sent_hdr_is_redrawn_in_parts_as_it_is_from_scratch() {
    // The output that is not there takes HDR when it is asked to.
    let files = [("hdr.toml", "[outputs.HEADLESS-1.hdr]\nenabled = true\n")];
    let args = ["--settings", "hdr.toml"];
    let compositor = Compositor::start_with("hdrparts", false, &files, &args);
    let mut ask = commands(&compositor);
    // The cursor moves: a little of the picture is put together anew,
    // and a little of each buffer is made into the signal anew.
    for (x, y) in [(100, 100), (300, 200), (640, 400), (101, 100)] {
        ask(json!({"do": "pointer-move", "x": x, "y": y})).unwrap();
        if !settled(&mut ask, &format!("with the cursor at {x},{y}")) {
            return;
        }
    }
}

#[test]
fn hdr_can_be_turned_on_and_off_and_white_made_brighter_while_running() {
    let compositor = Compositor::start("hdrlive", false);
    let mut ask = commands(&compositor);
    // HDR on and off and plain white brighter and dimmer, one after the
    // other; after each, with the cursor moved, what is on the output
    // is what drawing it from scratch gives.
    let steps = [
        ((true, 203), Some(203.0)),
        ((true, 400), Some(400.0)),
        ((false, 400), None),
        ((false, 120), None),
        ((true, 120), Some(120.0)),
    ];
    for (at, ((enabled, white), sent)) in steps.into_iter().enumerate() {
        let hdr = json!({"enabled": enabled, "white": white});
        let tried = json!({"do": "try-output", "output": "HEADLESS-1", "settings": {"hdr": hdr}});
        ask(tried).unwrap();
        let outputs = ask(json!({"do": "outputs"})).unwrap();
        assert_eq!(outputs["outputs"][0]["hdr"]["sent"].as_f64(), sent, "{hdr}");
        let x = 100 + at * 50;
        ask(json!({"do": "pointer-move", "x": x, "y": 100})).unwrap();
        if !settled(&mut ask, &format!("after {hdr}")) {
            return;
        }
    }
    // What is no brightness is not tried.
    let hdr = json!({"hdr": {"enabled": true, "white": 5000}});
    assert!(ask(json!({"do": "try-output", "output": "HEADLESS-1", "settings": hdr})).is_err());
}

#[test]
fn what_is_behind_a_surface_is_blurred_only_where_its_client_asks() {
    let compositor = Compositor::start("blur", false);
    let mut client = compositor.client();
    let registry = client.display.get_registry();
    let globals = client.roundtrip(Duration::from_secs(5));
    let shm: WlShm = bind(&registry, &globals);
    let output: WlOutput = bind(&registry, &globals);
    let wl_compositor: WlCompositor = bind(&registry, &globals);
    let subcompositor: WlSubcompositor = bind(&registry, &globals);
    let wm_base: XdgWmBase = bind(&registry, &globals);
    let effects: ExtBackgroundEffectManagerV1 = bind(&registry, &globals);
    let sources: ExtOutputImageCaptureSourceManagerV1 = bind(&registry, &globals);
    let manager: ExtImageCopyCaptureManagerV1 = bind(&registry, &globals);

    let surface = wl_compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let _toplevel = xdg_surface.get_toplevel();
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    let serial = client.windows.iter().find_map(|event| match event {
        XdgEvent::XdgSurface(_, xdg_surface::Event::Configure { serial }) => Some(*serial),
        _ => None,
    });
    xdg_surface.ack_configure(serial.expect("a configure"));
    if compositor.stderr().contains("no renderer") {
        eprintln!("the compositor draws nothing here, not looking at the pixels");
        return;
    }

    // A window of thin stripes, black and white, and over all of it a
    // surface that shows nothing of its own: what is behind the left
    // half of that is to be blurred.
    let (width, height) = (400, 200);
    let size = width * height * 4;
    let stripes: Vec<u8> = (0..width * height)
        .flat_map(|pixel| [if pixel % width % 4 < 2 { 0 } else { 255 }; 4])
        .collect();
    let striped = File::from(memfd_create("stripes", MemfdFlags::CLOEXEC).unwrap());
    striped.write_all_at(&stripes, 0).unwrap();
    let pool = shm.create_pool(striped.as_fd(), size);
    let below = pool.create_buffer(0, width, height, width * 4, Format::Xrgb8888);
    let clear = pixels(width * height, [0; 4]);
    let pool = shm.create_pool(clear.as_fd(), size);
    let above = pool.create_buffer(0, width, height, width * 4, Format::Argb8888);
    let glass = wl_compositor.create_surface();
    let _sub = subcompositor.get_subsurface(&glass, &surface);
    let effect = effects.get_background_effect(&glass);
    let region = wl_compositor.create_region();
    region.add(0, 0, width / 2, height);
    effect.set_blur_region(Some(&region));
    glass.attach(Some(&above), 0, 0);
    glass.commit();
    surface.attach(Some(&below), 0, 0);
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    // The window has come when the effect it comes with is over.
    thread::sleep(Duration::from_millis(600));

    let (wide, high) = (1280, 800);
    let all = wide * high * 4;
    let file = pixels(wide * high, [0xaa; 4]);
    let pool = shm.create_pool(file.as_fd(), all);
    let buffer = pool.create_buffer(0, wide, high, wide * 4, Format::Xrgb8888);
    let source = sources.create_source(&output);
    let session = manager.create_session(&source, Options(0));
    let frame = session.create_frame();
    frame.attach_buffer(&buffer);
    frame.damage_buffer(0, 0, wide, high);
    frame.capture();
    assert!(client.captured(), "the capture failed");
    let mut copied = vec![0; all as usize];
    file.read_exact_at(&mut copied, 0).unwrap();
    let at = |x: i32, y: i32| copied[((y * wide + x) * 4) as usize];

    // The right half is the stripes as they are, and it is found by them:
    // the first row and column from which black and white take turns.
    let sharp = |x: i32, y: i32| {
        let row: Vec<u8> = (0..8).map(|step| at(x + step, y)).collect();
        row.iter().all(|&level| level <= 2 || level >= 253)
            && row.windows(3).all(|three| three[0] != three[2])
    };
    let found = (0..high)
        .flat_map(|y| (0..wide - 8).map(move |x| (x, y)))
        .find(|&(x, y)| sharp(x, y));
    let (left, top) = found.expect("the stripes are somewhere");
    let (x, y) = (left - width / 2, top);
    assert!(
        x >= 0,
        "the stripes begin at {left}, left of half the window"
    );
    for row in [10, height / 2, height - 10] {
        assert!(sharp(x + width * 3 / 4, y + row), "row {row} on the right");
        // Behind the glass they have run into each other: grey, and the
        // same grey from one pixel to the next.
        let blurred: Vec<u8> = (0..8)
            .map(|step| at(x + width / 4 + step, y + row))
            .collect();
        let (low, high) = (blurred.iter().min().unwrap(), blurred.iter().max().unwrap());
        assert!(
            *low > 60 && *high < 200 && high - low < 12,
            "row {row}: {blurred:?}"
        );
    }
    drop((effect, region, below, above, buffer));
}

#[test]
fn what_changes_behind_glass_shows_blurred_a_moment_later() {
    let compositor = Compositor::start("glass", false);
    let mut ask = commands(&compositor);
    let mut client = compositor.client();
    let registry = client.display.get_registry();
    let globals = client.roundtrip(Duration::from_secs(5));
    let shm: WlShm = bind(&registry, &globals);
    let wl_compositor: WlCompositor = bind(&registry, &globals);
    let subcompositor: WlSubcompositor = bind(&registry, &globals);
    let wm_base: XdgWmBase = bind(&registry, &globals);
    let effects: ExtBackgroundEffectManagerV1 = bind(&registry, &globals);

    let surface = wl_compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let _toplevel = xdg_surface.get_toplevel();
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    let serial = client.windows.iter().find_map(|event| match event {
        XdgEvent::XdgSurface(_, xdg_surface::Event::Configure { serial }) => Some(*serial),
        _ => None,
    });
    xdg_surface.ack_configure(serial.expect("a configure"));

    // A window in one colour, and over all of it a surface that shows
    // nothing of its own, with what is behind its left half blurred.
    let (width, height) = (400, 200);
    let size = width * height * 4;
    let colored = |pixel: [u8; 4]| {
        let pool = shm.create_pool(pixels(width * height, pixel).as_fd(), size);
        pool.create_buffer(0, width, height, width * 4, Format::Xrgb8888)
    };
    // Blue, green and red, as the bytes of a pixel are in memory.
    let [red, green, blue] = [[0, 0, 255, 255], [0, 255, 0, 255], [255, 0, 0, 255]].map(colored);
    let pool = shm.create_pool(pixels(width * height, [0; 4]).as_fd(), size);
    let above = pool.create_buffer(0, width, height, width * 4, Format::Argb8888);
    let glass = wl_compositor.create_surface();
    let _sub = subcompositor.get_subsurface(&glass, &surface);
    let effect = effects.get_background_effect(&glass);
    let region = wl_compositor.create_region();
    region.add(0, 0, width / 2, height);
    effect.set_blur_region(Some(&region));
    glass.attach(Some(&above), 0, 0);
    glass.commit();
    surface.attach(Some(&red), 0, 0);
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    // The window has come when the effect it comes with is over.
    thread::sleep(Duration::from_millis(600));
    if !settled(&mut ask, "a window with glass") {
        return;
    }

    // It turns green, which is blurred at once, the picture there was
    // being old; and blue while that one is new, which has to wait.
    for (color, wait) in [(&green, 40), (&blue, 400)] {
        surface.attach(Some(color), 0, 0);
        surface.damage(0, 0, width, height);
        surface.commit();
        client.roundtrip(Duration::from_secs(5));
        thread::sleep(Duration::from_millis(wait));
    }
    // What the output shows, not what is drawn anew for a screenshot:
    // nothing of the window is green any more, behind the glass or
    // beside it.
    let path = compositor.dir.join("glass");
    let differing = ask(json!({"do": "check-damage", "dump": path})).unwrap();
    assert_eq!(differing, json!({"pixels": 0, "area": null}));
    let shown = fs::read_dir(&compositor.dir).unwrap().find_map(|entry| {
        let path = entry.unwrap().path();
        let name = path.file_name()?.to_str()?;
        (name.starts_with("glass.") && name.ends_with(".shown.ppm")).then_some(path)
    });
    let picture = fs::read(shown.expect("what the output shows")).unwrap();
    let rows = picture.len() - 1280 * 800 * 3;
    let (mut greens, mut blues) = (0, 0);
    for pixel in picture[rows..].chunks_exact(3) {
        greens += usize::from(pixel[1] > 200 && pixel[2] < 50);
        blues += usize::from(pixel[2] > 200 && pixel[1] < 50 && pixel[0] < 50);
    }
    assert_eq!(greens, 0, "the glass shows what was behind it before");
    assert!(
        blues > (width * height) as usize * 9 / 10,
        "{blues} of blue"
    );
    drop((effect, region, red, green, blue, above));
}

#[test]
fn a_turned_output_shows_its_picture_turned() {
    let compositor = Compositor::start("turned", false);
    let mut ask = commands(&compositor);
    let tried = json!({"do": "try-output", "output": "HEADLESS-1", "settings": {"rotation": 90}});
    ask(tried).unwrap();
    let mut client = compositor.client();
    let registry = client.display.get_registry();
    let globals = client.roundtrip(Duration::from_secs(5));
    let shm: WlShm = bind(&registry, &globals);
    let wl_compositor: WlCompositor = bind(&registry, &globals);
    let wm_base: XdgWmBase = bind(&registry, &globals);
    let surface = wl_compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let _toplevel = xdg_surface.get_toplevel();
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    let serial = client.windows.iter().find_map(|event| match event {
        XdgEvent::XdgSurface(_, xdg_surface::Event::Configure { serial }) => Some(*serial),
        _ => None,
    });
    xdg_surface.ack_configure(serial.expect("a configure"));
    let (width, height) = (300, 200);
    let colored = |pixel: [u8; 4]| {
        let pool = shm.create_pool(pixels(width * height, pixel).as_fd(), width * height * 4);
        pool.create_buffer(0, width, height, width * 4, Format::Xrgb8888)
    };
    let [red, green] = [[0, 0, 255, 255], [0, 255, 0, 255]].map(colored);
    surface.attach(Some(&red), 0, 0);
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    thread::sleep(Duration::from_millis(600));
    if !settled(&mut ask, "a window on a turned output") {
        return;
    }
    // Drawn again in part, it is as it would be drawn from scratch.
    surface.attach(Some(&green), 0, 0);
    surface.damage(0, 0, width, height);
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    assert!(settled(&mut ask, "a window drawn again in part"));

    // The output's buffer holds the picture turned clockwise; a
    // screenshot is the way round it is seen.
    let windows = ask(json!({"do": "windows"})).unwrap();
    let rect = &windows[0]["rect"];
    let at = |index: usize| rect[index].as_i64().unwrap() as usize;
    let (x, y) = (at(0) + at(2) / 2, at(1) + at(3) / 2);
    let path = compositor.dir.join("turned");
    ask(json!({"do": "check-damage", "dump": path})).unwrap();
    let shown = fs::read(compositor.dir.join("turned.HEADLESS-1.shown.ppm")).unwrap();
    let header = b"P6\n1280 800\n255\n";
    assert_eq!(&shown[..header.len()], header);
    let pixel = &shown[header.len() + ((x) * 1280 + (1280 - 1 - y)) * 3..][..3];
    assert_eq!(pixel, [0, 255, 0], "the middle of the window at {x},{y}");
    let path = compositor.dir.join("seen.ppm");
    ask(json!({"do": "screenshot", "path": path, "cursor": false})).unwrap();
    assert!(fs::read(path).unwrap().starts_with(b"P6\n800 1280\n"));
    drop((red, green));
}

/// Asks the compositor things on its own socket, which comes a moment
/// after the one for clients: what each answer has under `ok`, or under
/// `err`.
fn commands(compositor: &Compositor) -> impl FnMut(Value) -> Result<Value, Value> {
    let path = compositor
        .dir
        .join("oriel")
        .join(format!("{}.sock", compositor.socket));
    let deadline = Instant::now() + Duration::from_secs(5);
    let socket = loop {
        match UnixStream::connect(&path) {
            Ok(socket) => break socket,
            Err(err) => assert!(Instant::now() < deadline, "no socket of its own: {err}"),
        }
        thread::sleep(Duration::from_millis(10));
    };
    let mut answers = BufReader::new(socket.try_clone().unwrap());
    move |request: Value| {
        writeln!(&socket, "{request}").unwrap();
        let mut answer = String::new();
        answers.read_line(&mut answer).unwrap();
        let mut answer: Value = serde_json::from_str(&answer).unwrap();
        match answer.get("err") {
            Some(err) => Err(err.clone()),
            None => Ok(answer["ok"].take()),
        }
    }
}

/// Whether what every output shows is what it would show drawn from
/// scratch, once the frame that is due is drawn. Without a renderer
/// there is nothing to look at, which is said and is no failure.
fn settled(ask: &mut impl FnMut(Value) -> Result<Value, Value>, when: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    let differing = loop {
        match ask(json!({"do": "check-damage"})) {
            Ok(Value::Null) => {}
            Ok(differing) => break differing,
            Err(err) if err["message"].as_str().unwrap().contains("renderer") => {
                eprintln!("the compositor draws nothing here, not looking at the pixels");
                return false;
            }
            Err(err) => panic!("{when}: {err}"),
        }
        assert!(Instant::now() < deadline, "no frame was drawn");
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(differing, json!({"pixels": 0, "area": null}), "{when}");
    true
}

#[test]
fn the_title_of_a_window_is_drawn_from_the_frame_it_is_first_shown_in() {
    use protocols::xdg_decoration::client::ZxdgDecorationManagerV1;
    use protocols::xdg_decoration::zxdg_toplevel_decoration_v1::Mode;
    let compositor = Compositor::start("title", false);
    let mut ask = commands(&compositor);
    let mut client = compositor.client();
    let registry = client.display.get_registry();
    let globals = client.roundtrip(Duration::from_secs(5));
    let shm: WlShm = bind(&registry, &globals);
    let wl_compositor: WlCompositor = bind(&registry, &globals);
    let wm_base: XdgWmBase = bind(&registry, &globals);
    let decorations: ZxdgDecorationManagerV1 = bind(&registry, &globals);

    // A window with a frame of the compositor's, and nothing to call it.
    let (width, height) = (400, 200);
    let surface = wl_compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let toplevel = xdg_surface.get_toplevel();
    let decoration = decorations.get_toplevel_decoration(&toplevel);
    decoration.set_mode(Mode::ServerSide);
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    let serial = client.windows.iter().rev().find_map(|event| match event {
        XdgEvent::XdgSurface(_, xdg_surface::Event::Configure { serial }) => Some(*serial),
        _ => None,
    });
    xdg_surface.ack_configure(serial.expect("a configure"));
    let content = pixels(width * height, [0x10, 0x80, 0xf0, 0xff]);
    let pool = shm.create_pool(content.as_fd(), width * height * 4);
    let shown = pool.create_buffer(0, width, height, width * 4, Format::Argb8888);
    surface.attach(Some(&shown), 0, 0);
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    if !settled(&mut ask, "a window without a title") {
        return;
    }
    let picture = |ask: &mut dyn FnMut(Value) -> Result<Value, Value>, name: &str| {
        let path = compositor.dir.join(name);
        ask(json!({"do": "screenshot", "path": path, "cursor": false})).unwrap();
        fs::read(path).unwrap()
    };
    let untitled = picture(&mut ask, "untitled.ppm");
    // Nothing asks for the words beforehand: they are there in the
    // frame that first shows them, and in what is redrawn in parts.
    toplevel.set_title("A window that is called something");
    client.roundtrip(Duration::from_secs(5));
    assert!(settled(&mut ask, "a window with a title"));
    assert!(
        picture(&mut ask, "titled.ppm") != untitled,
        "no title was drawn"
    );
    drop(decoration);
}

#[test]
fn every_output_is_redrawn_in_parts_as_it_is_from_scratch_while_outputs_come_and_go() {
    let args = ["--outputs", "2"];
    let compositor = Compositor::start_with("outputs", false, &[], &args);
    let mut ask = commands(&compositor);
    let placed = |ask: &mut dyn FnMut(Value) -> Result<Value, Value>| {
        let outputs = ask(json!({"do": "outputs"})).unwrap();
        let outputs = outputs["outputs"].as_array().unwrap().iter();
        let told = outputs.map(|output| {
            let (name, rect) = (&output["name"], &output["rect"]);
            format!("{name} {rect} {} {}", output["scale"], output["workspace"])
        });
        told.collect::<Vec<_>>()
    };
    assert_eq!(
        placed(&mut ask),
        [
            r#""HEADLESS-1" [0,0,1280,800] 1.0 0"#,
            r#""HEADLESS-2" [1280,0,1280,800] 1.0 null"#
        ]
    );
    // The cursor on one output, across the edge between two, where part
    // of it is on each, and on the other.
    for x in [100, 1270, 1279, 1280, 1290, 2000, 1281, 600] {
        ask(json!({"do": "pointer-move", "x": x, "y": 400})).unwrap();
        if !settled(&mut ask, &format!("with the cursor at {x}")) {
            return;
        }
    }
    // A third comes, twice as dense, to the right of the others.
    let added = ask(json!({"do": "output-add", "width": 640, "height": 480, "scale": 2}));
    assert_eq!(added, Ok(json!("HEADLESS-3")));
    assert_eq!(
        placed(&mut ask)[2],
        r#""HEADLESS-3" [2560,0,640,480] 2.0 null"#
    );
    ask(json!({"do": "pointer-move", "x": 2700, "y": 100})).unwrap();
    settled(&mut ask, "with a third output");
    // The one in the middle goes: the third closes the gap, and the
    // cursor is where it was, which is off it now.
    let remove = |name: &str| json!({"do": "output-remove", "output": name});
    assert_eq!(ask(remove("HEADLESS-2")), Ok(Value::Null));
    assert_eq!(
        placed(&mut ask),
        [
            r#""HEADLESS-1" [0,0,1280,800] 1.0 0"#,
            r#""HEADLESS-3" [1280,0,640,480] 2.0 null"#
        ]
    );
    settled(&mut ask, "with the second output gone");
    ask(json!({"do": "pointer-move", "x": 1500, "y": 100})).unwrap();
    settled(&mut ask, "with the cursor on what was the third output");
    assert_eq!(ask(remove("HEADLESS-3")), Ok(Value::Null));
    let last = ask(remove("HEADLESS-1")).unwrap_err();
    assert_eq!(last["message"], "the last output stays");
}

#[test]
fn what_connects_to_the_socket_of_a_sandbox_is_a_client_known_to_be_in_it() {
    let compositor = Compositor::start("sandbox", false);
    let timeout = Duration::from_secs(5);
    let mut engine = compositor.client();
    let registry = engine.display.get_registry();
    let globals = engine.roundtrip(timeout);
    let manager: WpSecurityContextManagerV1 = bind(&registry, &globals);
    let path = compositor.dir.join("sandbox");
    let listener = UnixListener::bind(&path).unwrap();
    let (close, done) = std::io::pipe().unwrap();
    let context = manager.create_listener(listener.as_fd(), close.as_fd());
    context.set_sandbox_engine("org.example.engine");
    context.set_app_id("org.example.App");
    context.set_instance_id("first");
    context.commit();
    context.destroy();
    engine.roundtrip(timeout);
    // From here on only the compositor listens.
    drop((listener, close));
    let log = compositor.stderr();
    for said in ["org.example.engine", "org.example.App", "first"] {
        assert!(log.contains(said), "{said} is not in:\n{log}");
    }

    // A client like any other, except that the privileged globals are
    // kept from it: it makes no sandboxes, for one.
    let mut inside = TestClient::new(UnixStream::connect(&path).unwrap());
    let registry = inside.display.get_registry();
    let globals = inside.roundtrip(timeout);
    let _: WlCompositor = bind(&registry, &globals);
    let manager = WpSecurityContextManagerV1::interface().name;
    let told = |event: &Event| match event {
        Event::WlRegistry(_, wl_registry::Event::Global { interface, .. }) => interface == manager,
        _ => false,
    };
    assert!(!globals.iter().any(told), "{manager} is among {globals:?}");

    // Whoever made the sandbox known need not stay.
    drop(engine);
    let mut later = TestClient::new(UnixStream::connect(&path).unwrap());
    later.display.get_registry();
    assert!(!later.roundtrip(timeout).is_empty());

    // Once it is done, nobody is listening, and who is in stays in.
    drop(done);
    let started = Instant::now();
    while UnixStream::connect(&path).is_ok() {
        assert!(started.elapsed() < timeout, "the socket is still open");
        thread::sleep(Duration::from_millis(10));
    }
    later.display.get_registry();
    assert!(!later.roundtrip(timeout).is_empty());
}

/// A DRM device of the test's own, which timelines are made on.
struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Card {}
impl drm::control::Device for Card {}

/// The first render node, where there is one.
fn render_node() -> Option<File> {
    let mut nodes: Vec<PathBuf> = fs::read_dir("/dev/dri")
        .ok()?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.to_string_lossy().contains("renderD"))
        .collect();
    nodes.sort();
    File::options()
        .read(true)
        .write(true)
        .open(nodes.first()?)
        .ok()
}

/// A dmabuf of the size of [`WINDOW`], all of one colour, given as red,
/// green and blue; what has to be kept while it is used comes with it.
fn solid_dmabuf(
    dmabuf: &ZwpLinuxDmabufV1,
    gbm: &gbm::Device<File>,
    [red, green, blue]: [u8; 3],
) -> (WlBuffer, Box<dyn Any>) {
    let (width, height) = (WINDOW.0 as u32, WINDOW.1 as u32);
    let (layout, flags) = (gbm::Format::Xrgb8888, gbm::BufferObjectFlags::LINEAR);
    let mut bo = gbm
        .create_buffer_object::<()>(width, height, layout, flags)
        .unwrap();
    bo.map_mut(0, 0, width, height, |map| {
        let stride = map.stride() as usize;
        let buffer = map.buffer_mut();
        for y in 0..height as usize {
            for x in 0..width as usize {
                let at = y * stride + x * 4;
                buffer[at..at + 4].copy_from_slice(&[blue, green, red, 255]);
            }
        }
    })
    .unwrap();
    let fd = bo.fd().unwrap();
    let modifier: u64 = bo.modifier().into();
    let (high, low) = ((modifier >> 32) as u32, modifier as u32);
    let params = dmabuf.create_params();
    params.add(fd.as_fd(), 0, 0, bo.stride(), high, low);
    let buffer = params.create_immed(WINDOW.0, WINDOW.1, format::XRGB8888.fourcc, Flags(0));
    (buffer, Box::new((fd, bo)))
}

/// A timeline on the test's device, as the device knows it and as a
/// client hands it to the compositor.
fn timeline(
    card: &Card,
    manager: &WpLinuxDrmSyncobjManagerV1,
) -> (drm::control::syncobj::Handle, WpLinuxDrmSyncobjTimelineV1) {
    use drm::control::Device;
    let handle = card.create_syncobj(false).unwrap();
    let fd = card.syncobj_to_fd(handle, false).unwrap();
    (handle, manager.import_timeline(fd.as_fd()))
}

/// Whether the globals have one of an interface.
fn offers(globals: &[Event], wanted: &str) -> bool {
    globals.iter().any(|event| {
        matches!(
            event,
            Event::WlRegistry(_, wl_registry::Event::Global { interface, .. }) if interface == wanted
        )
    })
}

#[test]
fn a_buffer_is_shown_once_it_is_drawn_and_given_back_by_its_release_point() {
    use drm::control::Device;
    let timeout = Duration::from_secs(5);
    let compositor = Compositor::start("syncobj", false);
    let mut client = compositor.client();
    let registry = client.display.get_registry();
    let globals = client.roundtrip(timeout);
    if !offers(&globals, "wp_linux_drm_syncobj_manager_v1") {
        eprintln!("no explicit synchronisation here, not trying it");
        return;
    }
    let node = render_node().expect("a render node, as the compositor has");
    let card = Card(node.try_clone().unwrap());
    let gbm = gbm::Device::new(node).unwrap();
    let shm: WlShm = bind(&registry, &globals);
    let wl_compositor: WlCompositor = bind(&registry, &globals);
    let wm_base: XdgWmBase = bind(&registry, &globals);
    let dmabuf = globals.iter().find_map(|event| match event {
        Event::WlRegistry(
            _,
            wl_registry::Event::Global {
                name, interface, ..
            },
        ) if interface == "zwp_linux_dmabuf_v1" => Some(*name),
        _ => None,
    });
    // The version from which a buffer is made without waiting.
    let dmabuf: ZwpLinuxDmabufV1 = registry.bind(dmabuf.unwrap(), 3);
    let syncobjs: WpLinuxDrmSyncobjManagerV1 = bind(&registry, &globals);
    let sources: ExtForeignToplevelImageCaptureSourceManagerV1 = bind(&registry, &globals);
    let manager: ExtImageCopyCaptureManagerV1 = bind(&registry, &globals);

    // A window shown in blue from memory of its own.
    let (width, height) = WINDOW;
    let surface = wl_compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let _toplevel = xdg_surface.get_toplevel();
    surface.commit();
    client.roundtrip(timeout);
    let serial = client.windows.iter().find_map(|event| match event {
        XdgEvent::XdgSurface(_, xdg_surface::Event::Configure { serial }) => Some(*serial),
        _ => None,
    });
    xdg_surface.ack_configure(serial.expect("a configure"));
    let blue = pixels(width * height, [255, 0, 0, 255]);
    let pool = shm.create_pool(blue.as_fd(), width * height * 4);
    let shown = pool.create_buffer(0, width, height, width * 4, Format::Xrgb8888);
    surface.attach(Some(&shown), 0, 0);
    surface.commit();
    let _list: ExtForeignToplevelListV1 = bind(&registry, &globals);
    client.roundtrip(timeout);
    let handle = client.toplevels.iter().find_map(|event| match event {
        ToplevelEvent::ExtForeignToplevelListV1(_, toplevel_list::Event::Toplevel { toplevel }) => {
            Some(toplevel.clone())
        }
        _ => None,
    });
    let source = sources.create_source(&handle.unwrap());
    let copy = pixels(width * height, [0xaa; 4]);
    let pool = shm.create_pool(copy.as_fd(), width * height * 4);
    let into = pool.create_buffer(0, width, height, width * 4, Format::Xrgb8888);
    // A session of its own each time: a later frame of one is only
    // copied once the window changes.
    let seen = |client: &mut TestClient| {
        let session = manager.create_session(&source, Options(0));
        let frame = session.create_frame();
        frame.attach_buffer(&into);
        frame.damage_buffer(0, 0, width, height);
        frame.capture();
        assert!(client.captured(), "the capture failed");
        frame.destroy();
        session.destroy();
        let mut pixel = [0; 4];
        copy.read_exact_at(&mut pixel, 0).unwrap();
        [pixel[2], pixel[1], pixel[0]]
    };
    assert!(near(seen(&mut client), [0, 0, 255]));

    // A buffer that is not drawn yet waits, and the window stays as it
    // was; once it is drawn, it is shown.
    let sync = syncobjs.get_surface(&surface);
    let (drawn, drawn_timeline) = timeline(&card, &syncobjs);
    let (first_back, first_back_timeline) = timeline(&card, &syncobjs);
    let (second_back, second_back_timeline) = timeline(&card, &syncobjs);
    let (red, _red) = solid_dmabuf(&dmabuf, &gbm, [255, 0, 0]);
    sync.set_acquire_point(&drawn_timeline, 0, 1);
    sync.set_release_point(&first_back_timeline, 0, 1);
    surface.attach(Some(&red), 0, 0);
    surface.commit();
    client.roundtrip(timeout);
    assert!(
        near(seen(&mut client), [0, 0, 255]),
        "shown before it is drawn"
    );
    card.syncobj_timeline_signal(&[drawn], &[1]).unwrap();
    client.roundtrip(timeout);
    assert!(near(seen(&mut client), [255, 0, 0]));

    // One drawn already takes its place at once, and the client has the
    // first back: its release point is reached, not the second's.
    let (green, _green) = solid_dmabuf(&dmabuf, &gbm, [0, 255, 0]);
    card.syncobj_timeline_signal(&[drawn], &[2]).unwrap();
    sync.set_acquire_point(&drawn_timeline, 0, 2);
    sync.set_release_point(&second_back_timeline, 0, 1);
    surface.attach(Some(&green), 0, 0);
    surface.commit();
    client.roundtrip(timeout);
    let reached = |handle| {
        let wait = card.syncobj_timeline_wait(&[handle], &[1], 0, true, true, false);
        wait.is_ok()
    };
    assert!(reached(first_back) && !reached(second_back));
    assert!(near(seen(&mut client), [0, 255, 0]));
}

/// Binds the formats of the compositor at a version, if it has any.
fn dmabuf_at(client: &mut TestClient, version: u32) -> Option<ZwpLinuxDmabufV1> {
    let timeout = Duration::from_secs(5);
    let registry = client.display.get_registry();
    let globals = client.roundtrip(timeout);
    let name = globals.iter().find_map(|event| match event {
        Event::WlRegistry(
            _,
            wl_registry::Event::Global {
                name, interface, ..
            },
        ) if interface == "zwp_linux_dmabuf_v1" => Some(*name),
        _ => None,
    })?;
    Some(registry.bind(name, version))
}

#[test]
fn feedback_names_the_device_as_the_version_of_it_says() {
    let timeout = Duration::from_secs(5);
    let compositor = Compositor::start("feed", false);
    let told = |version: u32| {
        let mut client = compositor.client();
        let dmabuf = dmabuf_at(&mut client, version)?;
        let _feedback = dmabuf.get_default_feedback();
        client.roundtrip(timeout);
        let main = client.dmabufs.iter().any(|event| {
            matches!(
                event,
                DmabufEvent::ZwpLinuxDmabufFeedbackV1(_, dmabuf_feedback::Event::MainDevice { .. })
            )
        });
        let flags = client.dmabufs.iter().find_map(|event| match event {
            DmabufEvent::ZwpLinuxDmabufFeedbackV1(
                _,
                dmabuf_feedback::Event::TrancheFlags { flags },
            ) => Some(*flags),
            _ => None,
        });
        Some((main, flags))
    };
    let Some(old) = told(5) else {
        eprintln!("no formats of dmabufs, skipping");
        return;
    };
    assert_eq!(old, (true, Some(TrancheFlags(0))));
    assert_eq!(told(6), Some((false, Some(TrancheFlags::SAMPLING))));
}

#[test]
fn the_planes_of_a_buffer_have_one_modifier_from_version_5() {
    let timeout = Duration::from_secs(5);
    let compositor = Compositor::start("planes", false);
    let plane = pixels(4, [0; 4]);
    let mut client = compositor.client();
    let Some(dmabuf) = dmabuf_at(&mut client, 5) else {
        eprintln!("no formats of dmabufs, skipping");
        return;
    };
    let params = dmabuf.create_params();
    params.add(plane.as_fd(), 0, 0, 4, 0, 0);
    params.add(plane.as_fd(), 1, 0, 4, 0, 1);
    let error = ParamsError::InvalidFormat.raw();
    assert_eq!(client.protocol_error(timeout), (params.id(), error));

    let mut client = compositor.client();
    let dmabuf = dmabuf_at(&mut client, 6).unwrap();
    let params = dmabuf.create_params();
    params.set_sampling_device(&[0; 3]);
    let error = ParamsError::InvalidDevTSize.raw();
    assert_eq!(client.protocol_error(timeout), (params.id(), error));
}

#[test]
fn what_was_not_offered_is_a_protocol_error_from_version_4() {
    let timeout = Duration::from_secs(5);
    // A format that is offered, with a modifier no driver has.
    let (format, modifier) = (format::XRGB8888.fourcc, 0x00ff_0000_0000_1234_u64);
    let (high, low) = ((modifier >> 32) as u32, modifier as u32);
    let compositor = Compositor::start("offer", false);
    let plane = pixels(4, [0; 4]);
    let mut client = compositor.client();
    let Some(dmabuf) = dmabuf_at(&mut client, 4) else {
        eprintln!("no formats of dmabufs, skipping");
        return;
    };
    let error = ParamsError::InvalidFormat.raw();
    let params = dmabuf.create_params();
    params.add(plane.as_fd(), 0, 0, 4, high, low);
    params.create(1, 1, format, Flags(0));
    assert_eq!(client.protocol_error(timeout), (params.id(), error));

    let mut client = compositor.client();
    let dmabuf = dmabuf_at(&mut client, 4).unwrap();
    let params = dmabuf.create_params();
    params.add(plane.as_fd(), 0, 0, 4, high, low);
    let _buffer = params.create_immed(1, 1, format, Flags(0));
    assert_eq!(client.protocol_error(timeout), (params.id(), error));

    // Before that it was not told, and only the buffer fails.
    let mut client = compositor.client();
    let dmabuf = dmabuf_at(&mut client, 3).unwrap();
    let params = dmabuf.create_params();
    params.add(plane.as_fd(), 0, 0, 4, high, low);
    params.create(1, 1, format, Flags(0));
    client.roundtrip(timeout);
    let failed = client.dmabufs.iter().any(|event| {
        matches!(
            event,
            DmabufEvent::ZwpLinuxBufferParamsV1(_, buffer_params::Event::Failed)
        )
    });
    assert!(failed);
}

#[test]
fn timeline_points_that_do_not_fit_the_buffer_are_a_protocol_error() {
    let timeout = Duration::from_secs(5);
    let compositor = Compositor::start("syncerr", false);
    let mut probe = compositor.client();
    probe.display.get_registry();
    if !offers(&probe.roundtrip(timeout), "wp_linux_drm_syncobj_manager_v1") {
        eprintln!("no explicit synchronisation here, not trying it");
        return;
    }
    let card = Card(render_node().expect("a render node, as the compositor has"));
    use WpLinuxDrmSyncobjSurfaceError as Error;
    let cases: [(&str, Error); 2] = [
        ("no buffer", Error::NoBuffer),
        ("shm", Error::UnsupportedBuffer),
    ];
    for (case, error) in cases {
        let mut client = compositor.client();
        let registry = client.display.get_registry();
        let globals = client.roundtrip(timeout);
        let wl_compositor: WlCompositor = bind(&registry, &globals);
        let syncobjs: WpLinuxDrmSyncobjManagerV1 = bind(&registry, &globals);
        let surface = wl_compositor.create_surface();
        let sync = syncobjs.get_surface(&surface);
        let (_, timeline) = timeline(&card, &syncobjs);
        sync.set_acquire_point(&timeline, 0, 1);
        sync.set_release_point(&timeline, 0, 2);
        let _kept = (case == "shm").then(|| {
            let shm: WlShm = bind(&registry, &globals);
            let file = pixels(4, [0; 4]);
            let pool = shm.create_pool(file.as_fd(), 16);
            let buffer = pool.create_buffer(0, 2, 2, 8, Format::Xrgb8888);
            surface.attach(Some(&buffer), 0, 0);
            (file, buffer)
        });
        surface.commit();
        assert_eq!(
            client.protocol_error(timeout),
            (sync.id(), error.raw()),
            "{case}"
        );
    }

    // Only one object says when a surface's buffers are drawn.
    let mut client = compositor.client();
    let registry = client.display.get_registry();
    let globals = client.roundtrip(timeout);
    let wl_compositor: WlCompositor = bind(&registry, &globals);
    let syncobjs: WpLinuxDrmSyncobjManagerV1 = bind(&registry, &globals);
    let surface = wl_compositor.create_surface();
    syncobjs.get_surface(&surface);
    syncobjs.get_surface(&surface);
    let error = wp_linux_drm_syncobj_manager_v1::Error::SurfaceExists;
    assert_eq!(client.protocol_error(timeout), (syncobjs.id(), error.raw()));
}

#[test]
fn a_pointer_moved_over_time_is_answered_once_there_and_others_meanwhile() {
    let compositor = Compositor::start("glide", false);
    let mut ask = commands(&compositor);
    let mut other = commands(&compositor);
    let started = Instant::now();
    thread::scope(|scope| {
        let moving = scope.spawn(move || {
            let moved = json!({"do": "pointer-move", "x": 600, "y": 400, "duration": 300});
            ask(moved).unwrap();
            started.elapsed()
        });
        // The compositor goes on with everything else while it moves.
        thread::sleep(Duration::from_millis(50));
        other(json!({"do": "hello"})).unwrap();
        assert!(!moving.is_finished(), "answered before it was there");
        let took = moving.join().unwrap();
        assert!(took >= Duration::from_millis(300), "{took:?}");
    });
}

#[test]
fn the_screen_is_kept_awake_while_the_connection_that_asked_is_there() {
    let compositor = Compositor::start("awake", false);
    let mut keeps = commands(&compositor);
    let mut ask = commands(&compositor);
    let held = |ask: &mut dyn FnMut(Value) -> Result<Value, Value>| {
        ask(json!({"do": "lock"})).unwrap()["inhibit"].clone()
    };
    let inhibit = json!({"do": "inhibit", "who": "org.example.player", "why": "a film"});
    let first = keeps(inhibit.clone()).unwrap();
    keeps(inhibit).unwrap();
    assert_eq!(held(&mut ask).as_array().unwrap().len(), 2);
    // Only the connection that holds it lets it go.
    let other = ask(json!({"do": "uninhibit", "inhibit": first})).unwrap_err();
    assert_eq!(other["code"], "not-found");
    keeps(json!({"do": "uninhibit", "inhibit": first})).unwrap();
    assert_eq!(
        held(&mut ask),
        json!([{"who": "org.example.player", "why": "a film"}])
    );
    // The rest goes with the connection.
    drop(keeps);
    let deadline = Instant::now() + Duration::from_secs(5);
    while held(&mut ask) != json!([]) {
        assert!(Instant::now() < deadline, "still held");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn in_the_overview_a_window_has_its_title_below_it() {
    let compositor = Compositor::start("ovtitle", false);
    let mut ask = commands(&compositor);
    let mut client = compositor.client();
    let registry = client.display.get_registry();
    let globals = client.roundtrip(Duration::from_secs(5));
    let shm: WlShm = bind(&registry, &globals);
    let wl_compositor: WlCompositor = bind(&registry, &globals);
    let wm_base: XdgWmBase = bind(&registry, &globals);

    // A window that draws its own frame, so that its title is nowhere
    // but where the overview puts it.
    let (width, height) = (400, 200);
    let surface = wl_compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let toplevel = xdg_surface.get_toplevel();
    toplevel.set_title("A window that is called something");
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    let serial = client.windows.iter().rev().find_map(|event| match event {
        XdgEvent::XdgSurface(_, xdg_surface::Event::Configure { serial }) => Some(*serial),
        _ => None,
    });
    xdg_surface.ack_configure(serial.expect("a configure"));
    let content = pixels(width * height, [0x10, 0x80, 0xf0, 0xff]);
    let pool = shm.create_pool(content.as_fd(), width * height * 4);
    let shown = pool.create_buffer(0, width, height, width * 4, Format::Argb8888);
    surface.attach(Some(&shown), 0, 0);
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    ask(json!({"do": "overview", "on": true})).unwrap();
    thread::sleep(Duration::from_millis(800));
    if !settled(&mut ask, "the overview") {
        return;
    }
    let picture = |ask: &mut dyn FnMut(Value) -> Result<Value, Value>, name: &str| {
        let path = compositor.dir.join(name);
        ask(json!({"do": "screenshot", "path": path, "cursor": false})).unwrap();
        fs::read(path).unwrap()
    };
    let titled = picture(&mut ask, "titled.ppm");
    toplevel.set_title("");
    client.roundtrip(Duration::from_secs(5));
    assert!(settled(&mut ask, "without a title"));
    assert!(
        picture(&mut ask, "untitled.ppm") != titled,
        "no title was drawn"
    );
}

#[test]
fn the_titles_of_the_overview_stay_on_its_screen() {
    let args = ["--outputs", "2"];
    let compositor = Compositor::start_with("ovscreens", false, &[], &args);
    let mut ask = commands(&compositor);
    let mut client = compositor.client();
    let registry = client.display.get_registry();
    let globals = client.roundtrip(Duration::from_secs(5));
    let shm: WlShm = bind(&registry, &globals);
    let wl_compositor: WlCompositor = bind(&registry, &globals);
    let wm_base: XdgWmBase = bind(&registry, &globals);

    let (width, height) = (400, 200);
    let surface = wl_compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let toplevel = xdg_surface.get_toplevel();
    toplevel.set_title("A window that is called something");
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    let serial = client.windows.iter().rev().find_map(|event| match event {
        XdgEvent::XdgSurface(_, xdg_surface::Event::Configure { serial }) => Some(*serial),
        _ => None,
    });
    xdg_surface.ack_configure(serial.expect("a configure"));
    let content = pixels(width * height, [0x10, 0x80, 0xf0, 0xff]);
    let pool = shm.create_pool(content.as_fd(), width * height * 4);
    let shown = pool.create_buffer(0, width, height, width * 4, Format::Argb8888);
    surface.attach(Some(&shown), 0, 0);
    surface.commit();
    client.roundtrip(Duration::from_secs(5));
    // On the workspace to the right of the one the first screen shows,
    // whose card in the overview reaches past that screen's right edge,
    // where the second screen is.
    let windows = ask(json!({"do": "windows"})).unwrap();
    let window = windows["windows"][0]["id"].clone();
    ask(json!({"do": "add-workspace"})).unwrap();
    let moved =
        json!({"do": "move-to-workspace", "window": window, "workspace": 1, "follow": false});
    ask(moved).unwrap();
    ask(json!({"do": "overview", "on": true})).unwrap();
    thread::sleep(Duration::from_millis(800));
    if !settled(&mut ask, "the overview") {
        return;
    }
    let picture = |ask: &mut dyn FnMut(Value) -> Result<Value, Value>, name: &str| {
        let path = compositor.dir.join(name);
        let taken =
            json!({"do": "screenshot", "path": path, "output": "HEADLESS-2", "cursor": false});
        ask(taken).unwrap();
        fs::read(path).unwrap()
    };
    let titled = picture(&mut ask, "titled.ppm");
    toplevel.set_title("");
    client.roundtrip(Duration::from_secs(5));
    assert!(settled(&mut ask, "without a title"));
    assert!(
        picture(&mut ask, "untitled.ppm") == titled,
        "the title was drawn on the other screen"
    );
}

#[test]
fn what_is_behind_the_cards_is_blurred_once_unless_the_wallpaper_is_said_to_move() {
    let compositor = Compositor::start("backdrop", false);
    let mut ask = commands(&compositor);
    let mut client = compositor.client();
    let registry = client.display.get_registry();
    let globals = client.roundtrip(Duration::from_secs(5));
    let shm: WlShm = bind(&registry, &globals);
    let wl_compositor: WlCompositor = bind(&registry, &globals);
    let shell: ZwlrLayerShellV1 = bind(&registry, &globals);

    // A wallpaper of thin stripes, black and white.
    let (wide, high) = (1280, 800);
    let wallpaper = wl_compositor.create_surface();
    let layer = shell.get_layer_surface(&wallpaper, None, Layer::Background, "wallpaper");
    layer.set_size(wide as u32, high as u32);
    wallpaper.commit();
    client.roundtrip(Duration::from_secs(5));
    let serial = client.layers.iter().find_map(|event| match event {
        LayerEvent::ZwlrLayerSurfaceV1(_, layer_surface::Event::Configure { serial, .. }) => {
            Some(*serial)
        }
        _ => None,
    });
    layer.ack_configure(serial.expect("a configure"));
    let stripes: Vec<u8> = (0..wide * high)
        .flat_map(|pixel| [if pixel % wide % 4 < 2 { 0 } else { 255 }; 4])
        .collect();
    let striped = File::from(memfd_create("stripes", MemfdFlags::CLOEXEC).unwrap());
    striped.write_all_at(&stripes, 0).unwrap();
    let size = wide * high * 4;
    let pool = shm.create_pool(striped.as_fd(), size);
    let striped = pool.create_buffer(0, wide, high, wide * 4, Format::Xrgb8888);
    let white = pixels(wide * high, [0xff; 4]);
    let pool = shm.create_pool(white.as_fd(), size);
    let white = pool.create_buffer(0, wide, high, wide * 4, Format::Xrgb8888);
    wallpaper.attach(Some(&striped), 0, 0);
    wallpaper.commit();
    client.roundtrip(Duration::from_secs(5));

    ask(json!({"do": "overview", "on": true})).unwrap();
    thread::sleep(Duration::from_millis(800));
    if !settled(&mut ask, "the overview") {
        return;
    }
    // How bright eight pixels in a row are, beside the card and in the
    // middle of it.
    let mut looked = 0;
    let mut look = |ask: &mut dyn FnMut(Value) -> Result<Value, Value>| {
        looked += 1;
        let path = compositor.dir.join(format!("backdrop{looked}.ppm"));
        ask(json!({"do": "screenshot", "path": path, "cursor": false})).unwrap();
        let picture = fs::read(path).unwrap();
        let rows = picture.len() - (wide * high * 3) as usize;
        let row = |x: i32, y: i32| -> Vec<u8> {
            let at = |step: i32| picture[rows + ((y * wide + x + step) * 3) as usize];
            (0..8).map(at).collect()
        };
        (row(8, high / 2), row(wide / 2, high / 2))
    };
    let grey = |row: &[u8]| row.iter().all(|&level| level > 60 && level < 200);
    let all_white = |row: &[u8]| row.iter().all(|&level| level >= 253);
    // Beside the card the stripes have run into each other; in it they
    // are as they are.
    let (beside, within) = look(&mut ask);
    assert!(grey(&beside), "beside the card: {beside:?}");
    assert!(within.contains(&0) && within.contains(&255), "{within:?}");

    // The wallpaper turns white: the card shows it, and what is behind
    // the cards stays the picture it was.
    wallpaper.attach(Some(&white), 0, 0);
    wallpaper.damage(0, 0, wide, high);
    wallpaper.commit();
    client.roundtrip(Duration::from_secs(5));
    thread::sleep(Duration::from_millis(300));
    assert!(settled(&mut ask, "another wallpaper"));
    let (still, within) = look(&mut ask);
    assert_eq!(still, beside, "blurred again");
    assert!(all_white(&within), "in the card: {within:?}");

    // Said to move, it is blurred again before long.
    ask(json!({"do": "live-wallpaper", "on": true})).unwrap();
    thread::sleep(Duration::from_millis(300));
    let (moved, _) = look(&mut ask);
    assert!(all_white(&moved), "beside the card: {moved:?}");
    assert!(settled(&mut ask, "a wallpaper that moves"));
    drop((striped, white, layer));
}
