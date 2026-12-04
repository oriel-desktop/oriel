//! The outputs: what each is and where it is among the others, and
//! `wl_output` and `xdg-output-v1`, which tell clients of them.
//!
//! Everything else in the compositor works in logical pixels, in one
//! space all outputs share: each has its place there. An output has a
//! scale, which need not be a whole number; one logical pixel is that
//! many physical pixels in each direction, and only the renderer and the
//! backends deal in those.
//!
//! An output may be turned, for a monitor that stands on its side or
//! upside down: everything is drawn the way round it is seen, and only
//! the last step of drawing it ([`crate::render::Renderer::encode`])
//! turns the picture into the monitor's own pixels. Its size here is
//! the way round it is seen; input devices that lie on it point at it
//! the way the monitor has it, which [`Output::seen_at`] undoes.
//!
//! The first of the outputs is the primary one, which is the one that is
//! meant where none is.
//!
//! What is decided for an output ([`crate::settings`]) is made so here,
//! when the output comes and whenever something else is decided.

use color::Description;
use protocols::presentation_time::WpPresentationFeedback;
use protocols::wayland::WlSurface;
use protocols::wayland::wl_output::{self, Mode, Subpixel, Transform, WlOutput};
use protocols::xdg_output_v1::{
    ZxdgOutputManagerV1, ZxdgOutputV1, zxdg_output_manager_v1, zxdg_output_v1,
};
use wire::{Bind, GlobalName};

use crate::backend::Head;

use crate::geometry::{Point, Rect, Scale, Size};
use crate::render::Mixer;
use crate::render::damage::DamageTracker;
use crate::render::glass::Glasses;
use crate::render::{Element, sideways};
use crate::settings::{self, Hdr};
use crate::state::State;
pub use crate::wm::ScreenId as OutputId;

pub struct Output {
    pub id: OutputId,
    pub name: String,
    pub description: String,
    /// What is decided for it is kept under.
    pub key: String,
    /// Where it comes among the outputs where nothing decides that: the
    /// id it was first told of by, which it keeps when it is plugged in
    /// again and is told of by another.
    order: u32,
    /// Where its top left corner is among the outputs, in logical pixels.
    pub origin: Point,
    /// In logical pixels.
    pub size: Size,
    /// In physical pixels, the way round it is seen, which is what the
    /// picture of it measures. A monitor has as many as it has, which a
    /// scale that is no whole number need not divide: the last logical
    /// pixel then reaches beyond them.
    pub pixels: Size,
    /// Which way round the picture is put into its buffers: turned so
    /// far clockwise.
    pub transform: Transform,
    /// In mHz.
    pub refresh: i32,
    pub scale: Scale,
    /// The scale the backend gave it, which it has while none is
    /// decided for it.
    picked: Scale,
    /// What is asked for as far as HDR goes.
    pub hdr: Hdr,
    /// What clients bind to hear of it.
    global: GlobalName,
    /// The objects clients bound, which hear about changes.
    pub handles: Vec<WlOutput>,
    /// The objects that tell of it in logical pixels.
    pub logical: Vec<ZxdgOutputV1>,
    /// What its last frames looked like.
    pub tracker: DamageTracker,
    /// The pictures kept of what is behind the glass it shows.
    pub glass: Glasses,
    /// Where its picture is put together, when its buffers hold a signal
    /// that things cannot be mixed in.
    pub mixer: Option<Mixer>,
    /// Those waiting to hear that the frame last sent to the backend is
    /// on the screen, which showed what they asked about.
    pub presenting: Vec<WpPresentationFeedback>,
    /// When the last frame came to be on the screen, by the clock of
    /// [`crate::protocol::presentation`].
    pub last_shown: Option<std::time::Duration>,
    /// What it is sent, as clients were last told, and the number that
    /// description is known by.
    pub color: (Description, u32),
}

impl Output {
    /// All of it, among the outputs.
    pub fn rect(&self) -> Rect {
        Rect::from_parts(self.origin, self.size)
    }

    /// Its physical pixels the way the monitor has them, which is what
    /// its buffers measure.
    pub fn mode(&self) -> Size {
        turn(self.transform, self.pixels)
    }

    /// Where on the desktop a place on it is, as an input device that
    /// lies on it has the place: in logical pixels from its top left
    /// corner, the way the monitor has it.
    pub fn seen_at(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let (w, h) = (f64::from(self.size.w), f64::from(self.size.h));
        let (x, y) = match self.transform {
            // The picture is turned clockwise on the monitor, so the
            // monitor's top edge is the left edge of what is seen.
            Transform::_90 => (y, h - x),
            Transform::_180 => (w - x, h - y),
            Transform::_270 => (w - y, x),
            _ => (x, y),
        };
        (x + f64::from(self.origin.x), y + f64::from(self.origin.y))
    }

    fn send_geometry(&self, handle: &WlOutput) {
        let (make, model) = ("oriel", "virtual");
        let (x, y) = (self.origin.x, self.origin.y);
        // Events newer than the bound version are skipped by the handle.
        handle.geometry(x, y, 0, 0, Subpixel::Unknown, make, model, self.transform);
    }

    fn send_mode(&self, handle: &WlOutput) {
        // A mode is a property of the hardware: physical pixels.
        let (flags, size) = (Mode::CURRENT | Mode::PREFERRED, self.mode());
        handle.mode(flags, size.w, size.h, self.refresh);
    }

    fn send_logical(&self, logical: &ZxdgOutputV1) {
        logical.logical_position(self.origin.x, self.origin.y);
        logical.logical_size(self.size.w, self.size.h);
    }

    /// Tells everyone who asked where it is and how large, anew.
    fn announce(&self) {
        for logical in &self.logical {
            self.send_logical(logical);
            // Newer ones are done when the output they belong to is.
            if logical.version() < 3 {
                logical.done();
            }
        }
        for handle in &self.handles {
            self.send_geometry(handle);
            self.send_mode(handle);
            handle.scale(self.scale.ceil());
            handle.done();
        }
    }
}

impl State {
    /// The first of the outputs, which is the one that is meant where
    /// none is.
    pub fn primary(&self) -> &Output {
        &self.outputs[0]
    }

    pub fn output(&self, id: OutputId) -> Option<&Output> {
        self.outputs.iter().find(|output| output.id == id)
    }

    pub fn output_mut(&mut self, id: OutputId) -> Option<&mut Output> {
        self.outputs.iter_mut().find(|output| output.id == id)
    }

    /// The output a point is on, or the one it is nearest to.
    pub fn output_at(&self, point: Point) -> &Output {
        let id = self.wm.screen_at(point).id;
        self.output(id).unwrap_or(self.primary())
    }

    /// The output that has the focus.
    pub fn current_output(&self) -> &Output {
        self.output(self.wm.current().id).unwrap_or(self.primary())
    }

    /// Where on the desktop a place on an output is, as an input device
    /// that lies on it has the place ([`Output::seen_at`]).
    pub fn seen_at(&self, id: OutputId, at: (f64, f64)) -> (f64, f64) {
        self.output(id).map_or(at, |output| output.seen_at(at))
    }

    /// The output a client means by an object it bound.
    pub fn output_of(&self, handle: &WlOutput) -> Option<&Output> {
        let bound = |output: &&Output| output.handles.contains(handle);
        self.outputs.iter().find(bound)
    }

    /// The largest scale any output has: what is drawn once for all of
    /// them is drawn for that.
    pub fn largest_scale(&self) -> Scale {
        let scales = self.outputs.iter().map(|output| output.scale);
        scales.max().unwrap_or_default()
    }

    /// Nothing that was drawn can be built upon: every output is drawn
    /// in full with its next frame.
    pub fn redraw_all(&mut self) {
        for output in &mut self.outputs {
            output.tracker.reset();
        }
    }

    /// Makes an output of what a backend tells of one. Neither where it
    /// is among the others nor anything that is decided for it is
    /// settled by this.
    pub(crate) fn new_output(&mut self, head: Head) -> Output {
        let sent = self.backend.signal(head.id).color;
        let color = (sent, self.color.fresh_id());
        Output {
            id: head.id,
            name: head.name,
            description: head.description,
            key: head.key,
            order: head.id.0,
            origin: Point::default(),
            size: head.size,
            pixels: head.pixels,
            transform: Transform::Normal,
            refresh: head.refresh.max(1),
            scale: head.scale,
            picked: head.scale,
            hdr: Hdr::default(),
            global: self.server.add_global::<WlOutput>(4),
            handles: Vec::new(),
            logical: Vec::new(),
            tracker: DamageTracker::default(),
            glass: Glasses::default(),
            mixer: None,
            presenting: Vec::new(),
            last_shown: None,
            color,
        }
    }

    /// There is another output. It goes before the others if it is
    /// decided to be the primary one, and after them if not.
    pub fn add_output(&mut self, head: Head) {
        if self.output(head.id).is_some() {
            return;
        }
        tracing::info!(
            "output {}: {} at scale {}",
            head.name,
            head.size,
            head.scale
        );
        let mut output = self.new_output(head);
        let id = output.id;
        // One plugged in again takes its place among the others again.
        let gone = self.gone_outputs.remove(&output.key);
        if let Some((_, order)) = gone {
            output.order = order;
        }
        self.wm.add_screen(id, output.rect());
        self.outputs.push(output);
        self.settle_output(id);
        self.arrange_outputs();
        if let Some((gone, _)) = gone {
            self.bring_back(gone, id);
        }
    }

    /// The windows that had to leave an output when it went go back to
    /// it, now that it is there again as `back`.
    fn bring_back(&mut self, gone: OutputId, back: OutputId) {
        let changed = self.wm.bring_back(gone, back);
        if !changed.is_empty() {
            tracing::info!("{} windows are back where they were", changed.len());
        }
        self.refit_windows(changed);
    }

    /// An output is gone. The last one stays whatever happens to it: a
    /// desktop is always somewhere.
    pub fn remove_output(&mut self, id: OutputId) {
        let Some(index) = self.outputs.iter().position(|output| output.id == id) else {
            return;
        };
        if self.outputs.len() == 1 {
            return;
        }
        let output = self.outputs.remove(index);
        tracing::info!("output {} is gone", output.name);
        self.server.remove_global(output.global);
        for feedback in output.presenting {
            feedback.discarded();
        }
        self.gamma_output_removed(id);
        self.layers_output_removed(id);
        let changed = self.wm.remove_screen(id);
        self.refit_windows(changed);
        self.arrange_outputs();
        // A monitor plugged in elsewhere is told of before it is told
        // to be gone from where it was.
        let same = |other: &Output| other.key == output.key;
        match self.outputs.iter_mut().find(|other| same(other)) {
            Some(back) => {
                back.order = output.order;
                let back = back.id;
                self.order_outputs();
                self.arrange_outputs();
                self.bring_back(id, back);
            }
            None => drop(self.gone_outputs.insert(output.key, (id, output.order))),
        }
        // The pointer may have been on it.
        let (x, y) = self.seat.position;
        self.pointer_motion(self.time_ms(), x, y);
    }

    /// Makes an output what is decided for it, as far as the backend
    /// leaves a choice: how often it shows a new picture, its scale,
    /// what it is sent, and whether it is the first. Where it is among
    /// the others is for [`State::arrange_outputs`].
    pub(crate) fn settle_output(&mut self, id: OutputId) {
        let Some(output) = self.output(id) else {
            return;
        };
        let decided = self.settings.of(&output.key, &output.name);
        let transform = decided.transform();
        // Turned the way the monitor has it, then the way it is seen.
        let turned = |size| turn(transform, turn(output.transform, size));
        let (size, pixels) = (turned(output.size), turned(output.pixels));
        let scale = decided.scale.unwrap_or(output.picked);
        if let Some(refresh) = self.backend.set_refresh(id, decided.refresh)
            && let Some(output) = self.output_mut(id).filter(|o| o.refresh != refresh)
        {
            output.refresh = refresh.max(1);
            output.announce();
        }
        if self.backend.scales() {
            self.backend.set_scale(id, scale);
            // A monitor has the pixels it has; anything else is as
            // large as it was made.
            match self.backend.fixed_pixels() {
                true => self.reshape_output(id, scale.logical(pixels), pixels, scale, transform),
                false => self.reshape_output(id, size, scale.size(size), scale, transform),
            }
        }
        self.set_hdr(id, decided.hdr);
        self.order_outputs();
    }

    /// The one that is decided to be the first is, and the others are
    /// in the order they were first found, whether or not they went in
    /// between.
    fn order_outputs(&mut self) {
        let settings = &self.settings;
        let first = |output: &Output| settings.of(&output.key, &output.name).primary;
        self.outputs
            .sort_by_key(|output| (!first(output), output.order));
    }

    /// Makes every output what is decided for it, and puts them where
    /// they belong.
    fn settle_outputs(&mut self) {
        let ids: Vec<OutputId> = self.outputs.iter().map(|output| output.id).collect();
        for id in ids {
            self.settle_output(id);
        }
        self.arrange_outputs();
    }

    /// Decides something else for the output of a name, for as long as
    /// what is tried stays ([`settings::TRIAL`]) unless it is kept.
    pub fn try_output(&mut self, name: &str, decided: settings::Output) -> Result<(), String> {
        decided.check(name)?;
        let named = |output: &&Output| output.name == name;
        let output = self.outputs.iter().find(named);
        let key = output.ok_or("there is no such output")?.key.clone();
        self.settings.try_out(&key, decided);
        self.settle_outputs();
        Ok(())
    }

    /// What is decided for the outputs now is kept from here on.
    pub fn keep_outputs(&mut self) -> Result<(), String> {
        let kept = self.settings.keep();
        if let Err(err) = &kept {
            tracing::warn!("what is decided for the outputs is not written down: {err}");
        }
        kept
    }

    /// What was tried for the outputs and not kept is given up.
    pub fn revert_outputs(&mut self) {
        if self.settings.revert() {
            tracing::info!("what was tried for the outputs is given up");
            self.settle_outputs();
        }
    }

    /// When what is tried for the outputs is given up by itself.
    pub(crate) fn outputs_deadline(&self) -> Option<std::time::Instant> {
        self.settings.deadline()
    }

    pub(crate) fn wake_outputs(&mut self, now: std::time::Instant) {
        if self.settings.deadline().is_some_and(|at| at <= now) {
            self.revert_outputs();
        }
    }

    /// Puts the outputs where they belong among each other: where it is
    /// decided, and those nothing is decided for in a row to the
    /// right of the rest, in the order they are in, all moved together
    /// so that the desktop starts at 0,0. Tells the window
    /// manager and the clients of what changed, and places anew what
    /// clients have put against the edges of the outputs.
    pub fn arrange_outputs(&mut self) {
        self.arrange(None);
    }

    /// The same, with an output that is another size or scale than it
    /// was, which clients hear of wherever it ends up.
    fn arrange(&mut self, resized: Option<OutputId>) {
        let placed = |output: &Output| self.settings.of(&output.key, &output.name).position;
        let fixed = self.outputs.iter().filter_map(|output| {
            let [x, _] = placed(output)?;
            Some(x + output.size.w)
        });
        let mut next = fixed.max().unwrap_or(0);
        let mut origins = Vec::new();
        for output in &self.outputs {
            let origin = match placed(output) {
                Some([x, y]) => Point::new(x, y),
                None => {
                    next += output.size.w;
                    Point::new(next - output.size.w, 0)
                }
            };
            origins.push(origin);
        }
        // The desktop starts at 0,0 whichever outputs are there: an
        // output left on its own at 1920,0 when the one beside it is
        // unplugged is at 0,0 until that one comes back. Clients see
        // where outputs are, and some take the top left of the
        // desktop to be 0,0 (Chrome then places its dialogs off the
        // window).
        let left = origins.iter().map(|origin| origin.x).min().unwrap_or(0);
        let top = origins.iter().map(|origin| origin.y).min().unwrap_or(0);
        for origin in &mut origins {
            *origin = Point::new(origin.x - left, origin.y - top);
        }
        for (output, origin) in self.outputs.iter_mut().zip(origins) {
            let moved = output.origin != origin;
            output.origin = origin;
            let known = self.wm.screen(output.id).map(|screen| screen.rect);
            if known != Some(output.rect()) || moved || resized == Some(output.id) {
                output.tracker.reset();
                output.announce();
            }
        }
        // The first output is the primary one, which shows the workspaces.
        let screens: Vec<_> = self.outputs.iter().map(|o| (o.id, o.rect())).collect();
        let changed = self.wm.set_screens(&screens);
        self.refit_windows(changed);
        // A menu was placed for the outputs as they were.
        self.close_menu();
        self.arrange_all_layers();
        self.configure_lock_surfaces();
    }

    /// Tells a client that a surface which is nowhere yet is on the
    /// output a window would open on, through every `wl_output` of it
    /// the client has bound. Clients that are not told their scale pick
    /// the one of their first buffer from this; where the surface
    /// really is, is told once it shows.
    pub fn announce_output(&mut self, surface: &WlSurface) {
        let client = surface.client().id();
        let handles = self.current_output().handles.iter();
        let bound: Vec<WlOutput> = handles
            .filter(|handle| handle.client().id() == client)
            .cloned()
            .collect();
        let Some(data) = self
            .surfaces
            .get_mut(surface)
            .filter(|data| data.outputs.is_empty())
        else {
            return;
        };
        for handle in &bound {
            surface.enter(handle);
        }
        data.outputs = bound;
    }

    /// Tells clients which outputs their surfaces are on, and the scale
    /// they would best draw at, which is the largest of those outputs:
    /// from this they pick the scale of their buffers. `scene` is what
    /// is to be seen; a surface that is not in it is told nothing new.
    pub(crate) fn update_surface_outputs(&mut self, scene: &[(Element, Option<WlSurface>)]) {
        for surface in self.surfaces.values_mut() {
            surface.home = None;
        }
        for (element, surface) in scene {
            let Some(surface) = surface else {
                continue;
            };
            let home = self.home(element.rect);
            let Some(data) = self.surfaces.get_mut(surface) else {
                continue;
            };
            data.home = data.home.or(home);
            let data = &self.surfaces[surface];
            let client = surface.client().id();
            let on = |output: &&Output| element.rect.intersect(output.rect()).is_some();
            let on: Vec<&Output> = self.outputs.iter().filter(on).collect();
            let scale = on.iter().map(|output| output.scale).max();
            let handles = on.iter().flat_map(|output| output.handles.iter());
            let wanted: Vec<WlOutput> = handles
                .filter(|handle| handle.client().id() == client)
                .cloned()
                .collect();
            if wanted == data.outputs && scale.is_none_or(|scale| scale == data.scale) {
                continue;
            }
            for left in data.outputs.iter().filter(|old| !wanted.contains(old)) {
                if left.is_alive() {
                    surface.leave(left);
                }
            }
            for entered in wanted.iter().filter(|new| !data.outputs.contains(new)) {
                surface.enter(entered);
            }
            let data = &mut self.surfaces[surface];
            data.outputs = wanted;
            if let Some(scale) = scale {
                data.tell_scale(surface, scale);
            }
        }
    }

    /// Changes how many physical pixels a logical pixel of an output
    /// is, which leaves it as large in logical ones.
    pub fn set_output_scale(&mut self, id: OutputId, scale: Scale) {
        if let Some(output) = self.output(id) {
            let (size, transform) = (output.size, output.transform);
            self.reshape_output(id, size, scale.size(size), scale, transform);
        }
    }

    /// Changes the size of an output and fits the windows to it.
    pub fn resize_output(&mut self, id: OutputId, size: Size) {
        if let Some(output) = self.output(id)
            && !size.is_empty()
        {
            let (scale, transform) = (output.scale, output.transform);
            self.reshape_output(id, size, scale.size(size), scale, transform);
        }
    }

    /// An output is another size, in logical pixels or in physical ones,
    /// has another scale or is turned another way.
    fn reshape_output(
        &mut self,
        id: OutputId,
        size: Size,
        pixels: Size,
        scale: Scale,
        transform: Transform,
    ) {
        let shape = (size, pixels, scale, transform);
        let other = |output: &&mut Output| {
            (output.size, output.pixels, output.scale, output.transform) != shape
        };
        let Some(output) = self.output_mut(id).filter(other) else {
            return;
        };
        let rescaled = output.scale != scale;
        (output.size, output.pixels, output.scale, output.transform) = shape;
        let (handles, mode) = (output.handles.clone(), output.mode());
        self.backend.resize(id, mode);
        // Every surface that was told it is on it hears of another
        // scale, shown or not; one that is on a denser output as well is
        // told so again with the next frame.
        for surface in self.surfaces.handles().into_iter().filter(|_| rescaled) {
            let data = &mut self.surfaces[&surface];
            let on = data.outputs.iter().any(|handle| handles.contains(handle));
            if on {
                data.tell_scale(&surface, scale);
            }
        }
        // Where the others are may follow from how large it is.
        self.arrange(Some(id));
    }
}

impl Bind<WlOutput> for State {
    fn bind(&mut self, this: &WlOutput, global: GlobalName) -> wire::Result {
        let named = |output: &&mut Output| output.global == global;
        let Some(output) = self.outputs.iter_mut().find(named) else {
            // Gone since the client heard of it; it hears that too.
            return Ok(());
        };
        output.send_geometry(this);
        output.send_mode(this);
        this.scale(output.scale.ceil());
        this.name(&output.name);
        this.description(&output.description);
        this.done();
        output.handles.push(this.clone());
        // Surfaces the client created before binding the output. What
        // of the client's shows is told where it is with the next frame.
        let client = this.client().id();
        let surfaces: Vec<WlSurface> = self.surfaces.handles();
        for surface in surfaces.iter().filter(|s| s.client().id() == client) {
            self.announce_output(surface);
        }
        Ok(())
    }
}

impl wl_output::Requests for State {
    fn destroyed(&mut self, this: &WlOutput) {
        for output in &mut self.outputs {
            output.handles.retain(|handle| handle != this);
        }
    }
}

impl Bind<ZxdgOutputManagerV1> for State {}

impl zxdg_output_manager_v1::Requests for State {
    fn get_xdg_output(
        &mut self,
        _: &ZxdgOutputManagerV1,
        id: ZxdgOutputV1,
        output: WlOutput,
    ) -> wire::Result {
        let bound = |known: &&mut Output| known.handles.contains(&output);
        let Some(known) = self.outputs.iter_mut().find(bound) else {
            // Of an output that is gone there is nothing to tell.
            return Ok(());
        };
        known.send_logical(&id);
        id.name(&known.name);
        id.description(&known.description);
        match id.version() < 3 {
            true => id.done(),
            false => output.done(),
        }
        known.logical.push(id);
        Ok(())
    }
}

impl zxdg_output_v1::Requests for State {
    fn destroyed(&mut self, this: &ZxdgOutputV1) {
        for output in &mut self.outputs {
            output.logical.retain(|logical| logical != this);
        }
    }
}

/// A size the other way round, where a transform lays it on its side.
fn turn(transform: Transform, size: Size) -> Size {
    match sideways(transform) {
        true => Size::new(size.h, size.w),
        false => size,
    }
}
