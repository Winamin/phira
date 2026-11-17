use super::{chart::ChartSettings, object::CtrlObject, Anim, AnimFloat, BpmList, Matrix, Note, Object, Point, RenderConfig, Resource, Vector};
use super::{
    note::{NoteRenderContext, RenderFrame},
    resource::NoteBuffer,
};
use crate::{
    ext::{get_viewport, NotNanExt, SafeTexture},
    judge::JudgeStatus,
    ui::Ui,
};
use macroquad::prelude::*;
use macroquad::texture::{render_target, RenderTarget};
use nalgebra::Rotation2;
#[cfg(not(target_arch = "wasm32"))]
use rayon::prelude::*;
use serde::Deserialize;
use std::cell::RefCell;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum UIElement {
    Pause = 1,
    ComboNumber = 2,
    Combo = 3,
    Score = 4,
    Bar = 5,
    Name = 6,
    Level = 7,
}

impl UIElement {
    pub fn from_u8(val: u8) -> Option<Self> {
        Some(match val {
            1 => Self::Pause,
            2 => Self::ComboNumber,
            3 => Self::Combo,
            4 => Self::Score,
            5 => Self::Bar,
            6 => Self::Name,
            7 => Self::Level,
            _ => return None,
        })
    }
}

pub struct GifFrames {
    /// time of each frame in milliseconds
    frames: Vec<(u128, SafeTexture)>,
    /// milliseconds
    total_time: u128,
}

impl GifFrames {
    pub fn new(frames: Vec<(u128, SafeTexture)>) -> Self {
        let total_time = frames.iter().map(|(time, _)| *time).sum();
        Self { frames, total_time }
    }

    pub fn get_time_frame(&self, time: u128) -> &SafeTexture {
        let mut time = time % self.total_time;
        for (t, frame) in &self.frames {
            if time < *t {
                return frame;
            }
            time -= t;
        }
        &self.frames.last().unwrap().1
    }

    pub fn get_prog_frame(&self, prog: f32) -> &SafeTexture {
        let time = (prog * self.total_time as f32) as u128;
        self.get_time_frame(time)
    }

    pub fn total_time(&self) -> u128 {
        self.total_time
    }
}

#[derive(Default)]
pub enum JudgeLineKind {
    #[default]
    Normal,
    Texture(SafeTexture, String),
    TextureGif(Anim<f32>, GifFrames, String),
    Text(Anim<String>),
    Paint(Anim<f32>, RefCell<(Option<RenderTarget>, bool)>),
}

#[derive(Clone)]
pub struct JudgeLineCache {
    update_order: Vec<u32>,
    not_plain_count: usize,
    above_indices: Vec<usize>,
    below_indices: Vec<usize>,
}

impl JudgeLineCache {
    pub fn new(notes: &mut [Note]) -> Self {
        notes
            .sort_by_key(|it| (it.plain(), !it.above, it.speed.not_nan(), ((it.height + it.object.translation.1.now() as f64) * it.speed).not_nan()));
        let mut res = Self {
            update_order: Vec::new(),
            not_plain_count: 0,
            above_indices: Vec::new(),
            below_indices: Vec::new(),
        };
        res.reset(notes);
        res
    }

    pub(crate) fn reset(&mut self, notes: &mut [Note]) {
        self.update_order = (0..notes.len() as u32).collect();
        self.above_indices.clear();
        self.below_indices.clear();
        let mut index = notes.iter().position(|it| it.plain()).unwrap_or(notes.len());
        self.not_plain_count = index;
        while notes.get(index).is_some_and(|it| it.above) {
            self.above_indices.push(index);
            let speed = notes[index].speed;
            loop {
                index += 1;
                if !notes.get(index).is_some_and(|it| it.above && it.speed == speed) {
                    break;
                }
            }
        }
        while index != notes.len() {
            self.below_indices.push(index);
            let speed = notes[index].speed;
            loop {
                index += 1;
                if !notes.get(index).is_some_and(|it| it.speed == speed) {
                    break;
                }
            }
        }
    }
}

pub struct JudgeLine {
    pub object: Object,
    pub ctrl_obj: RefCell<CtrlObject>,
    pub kind: JudgeLineKind,
    /// Height Animation, decribes the `height` of the line at a specific time
    ///
    /// The `height` here can be considered as the absolute 'y' coordinate of the notes attached to this line, which is calculated by
    /// ∫ v(t) dt, where v(t) is the speed of the line at time t.
    pub height: AnimFloat,
    pub incline: AnimFloat,
    pub notes: Vec<Note>,
    pub color: Anim<Color>,
    pub parent: Option<usize>,
    pub rot_with_parent: bool,
    pub z_index: i32,
    /// Whether to show notes below the line, here below is defined in the time axis, which means the note should already be judged
    ///
    /// TODO: Not sure
    pub show_below: bool,
    pub attach_ui: Option<UIElement>,

    pub cache: JudgeLineCache,
}

/// A worker only borrows animation data. In particular it cannot access the
/// line's textures, paint render pass, RefCell controls or Resource effects.
pub(crate) struct LineUpdateTask<'a> {
    object: &'a mut Object,
    notes: &'a mut [Note],
    active: &'a [u32],
}

pub(crate) struct LineRenderTask<'a> {
    notes: &'a [Note],
    cache: &'a JudgeLineCache,
    ctrl: CtrlObject,
    model: Matrix,
    alpha: f32,
    line_height: f64,
    show_below: bool,
    incline_sin: f32,
}

#[derive(Default)]
pub(crate) struct LineRenderBuffer {
    notes: RefCell<NoteBuffer>,
    ctrl: CtrlObject,
    bpm: BpmList,
    bpm_queried: bool,
}

impl LineRenderTask<'_> {
    pub(crate) fn prepare(&self, buffer: &mut LineRenderBuffer, frame: &RenderFrame, bpm: &BpmList, settings: &ChartSettings) {
        buffer.notes.borrow_mut().clear();
        buffer.ctrl = self.ctrl.clone();
        buffer.bpm = bpm.clone();
        buffer.bpm_queried = false;
        let mut context = NoteRenderContext {
            frame,
            model_stack: vec![self.model],
            note_buffer: &buffer.notes,
        };
        let mut config = RenderConfig {
            settings,
            ctrl_obj: &mut buffer.ctrl,
            line_height: self.line_height,
            appear_before: f64::INFINITY,
            draw_below: self.show_below,
            incline_sin: self.incline_sin,
        };
        if self.alpha < 0.0 {
            if !settings.pe_alpha_extension {
                return;
            }
            let w = (-self.alpha).floor() as u32;
            match w {
                1 => return,
                2 => config.draw_below = false,
                w if (100..1000).contains(&w) => config.appear_before = (w as f64 - 100.) / 10.,
                w if (1000..2000).contains(&w) => {}
                _ => {}
            }
        }
        // Preserve the original inversion and min/max expression order.
        let screen_to_world = |point| self.model.try_inverse().unwrap().transform_point(&point);
        let (vw, vh) = (1.1, 1.);
        let p = [
            screen_to_world(Point::new(-vw, -vh)),
            screen_to_world(Point::new(-vw, vh)),
            screen_to_world(Point::new(vw, -vh)),
            screen_to_world(Point::new(vw, vh)),
        ];
        let height_above = p[0].y.max(p[1].y.max(p[2].y.max(p[3].y))) * frame.aspect_ratio;
        let height_below = -p[0].y.min(p[1].y.min(p[2].y.min(p[3].y))) * frame.aspect_ratio;
        let agg = frame.config.aggressive;
        for note in self.notes.iter().take(self.cache.not_plain_count).filter(|it| it.above) {
            buffer.bpm_queried |= note.render_prepared(&mut context, &mut config, &mut buffer.bpm);
        }
        for index in &self.cache.above_indices {
            let speed = self.notes[*index].speed;
            let limit = height_above as f64 / speed;
            for note in self.notes[*index..].iter() {
                if !note.above || speed != note.speed {
                    break;
                }
                if agg && note.height - config.line_height + note.object.translation.1.now() as f64 > limit {
                    break;
                }
                buffer.bpm_queried |= note.render_prepared(&mut context, &mut config, &mut buffer.bpm);
            }
        }
        context.with_model(Matrix::identity().append_nonuniform_scaling(&Vector::new(1.0, -1.0)), |context| {
            for note in self.notes.iter().take(self.cache.not_plain_count).filter(|it| !it.above) {
                buffer.bpm_queried |= note.render_prepared(context, &mut config, &mut buffer.bpm);
            }
            for index in &self.cache.below_indices {
                let speed = self.notes[*index].speed;
                let limit = height_below as f64 / speed;
                for note in self.notes[*index..].iter() {
                    if speed != note.speed {
                        break;
                    }
                    if agg && note.height - config.line_height + note.object.translation.1.now() as f64 > limit {
                        break;
                    }
                    buffer.bpm_queried |= note.render_prepared(context, &mut config, &mut buffer.bpm);
                }
            }
        });
    }
}

impl LineUpdateTask<'_> {
    pub(crate) fn prepare(&mut self, time: f64, parallel: bool) {
        self.object.set_time(time);
        self.prepare_notes(time, parallel);
    }

    fn prepare_notes(&mut self, time: f64, parallel: bool) {
        #[cfg(not(target_arch = "wasm32"))]
        if parallel && self.active.len() >= 1024 {
            // Active IDs are sorted and retain never changes their order.
            // Split disjoint spans rather than sharing mutable notes with jobs.
            let mut spans = Vec::with_capacity(self.active.len().div_ceil(128));
            let mut remaining = &mut *self.notes;
            let mut offset = 0;
            for ids in self.active.chunks(128) {
                let end = *ids.last().unwrap() as usize + 1;
                let (span, rest) = remaining.split_at_mut(end - offset);
                spans.push((span, ids, offset));
                remaining = rest;
                offset = end;
            }
            spans.par_iter_mut().with_max_len(1).for_each(|(span, ids, offset)| {
                for &id in *ids {
                    span[id as usize - *offset].object.set_time(time);
                }
            });
            return;
        }
        #[cfg(target_arch = "wasm32")]
        let _ = parallel;
        for &id in self.active {
            self.notes[id as usize].object.set_time(time);
        }
    }
}

impl JudgeLine {
    pub(crate) fn pending_updates(&self) -> usize {
        self.cache.update_order.len()
    }

    pub(crate) fn update_task(&mut self) -> LineUpdateTask<'_> {
        LineUpdateTask {
            object: &mut self.object,
            notes: &mut self.notes,
            active: &self.cache.update_order,
        }
    }

    pub fn update(&mut self, res: &mut Resource, tr: Matrix, parent_rot: f32) {
        self.update_task().prepare_notes(res.time, false);
        self.finish_update(res, tr, parent_rot);
    }

    // Keep the original line/note traversal here, including Hold deadlines,
    // control-curve cursors, particle RNG and effects for newly dead notes.
    pub(crate) fn finish_update(&mut self, res: &mut Resource, tr: Matrix, parent_rot: f32) {
        // self.object.set_time(res.time); // this is done by chart, chart has to calculate transform for us
        self.height.set_time(res.time);
        let line_height = self.height.now();
        let mut ctrl_obj = self.ctrl_obj.borrow_mut();
        self.cache.update_order.retain(|id| {
            let note = &mut self.notes[*id as usize];
            note.update_effects(res, parent_rot, &tr, &mut ctrl_obj, line_height as f64);
            !note.dead()
        });
        drop(ctrl_obj);
        match &mut self.kind {
            JudgeLineKind::Text(anim) => {
                anim.set_time(res.time);
            }
            JudgeLineKind::Paint(anim, ..) => {
                anim.set_time(res.time);
            }
            JudgeLineKind::TextureGif(anim, ..) => {
                anim.set_time(res.time);
            }
            _ => {}
        }
        self.color.set_time(res.time);
        self.cache.above_indices.retain_mut(|index| {
            while matches!(self.notes[*index].judge, JudgeStatus::Judged) {
                if self
                    .notes
                    .get(*index + 1)
                    .is_some_and(|it| it.above && it.speed == self.notes[*index].speed)
                {
                    *index += 1;
                } else {
                    return false;
                }
            }
            true
        });
        self.cache.below_indices.retain_mut(|index| {
            while matches!(self.notes[*index].judge, JudgeStatus::Judged) {
                if self.notes.get(*index + 1).is_some_and(|it| it.speed == self.notes[*index].speed) {
                    *index += 1;
                } else {
                    return false;
                }
            }
            true
        });
    }

    pub fn fetch_rot(&self, lines: &[JudgeLine]) -> f32 {
        let mut rot = self.object.rotation.now();
        if self.rot_with_parent {
            if let Some(parent) = self.parent {
                rot += lines[parent].fetch_rot(lines);
            }
        }
        rot
    }

    pub fn fetch_pos(&self, res: &Resource, lines: &[JudgeLine]) -> Vector {
        if let Some(parent) = self.parent {
            let parent = &lines[parent];
            let parent_translation = parent.fetch_pos(res, lines);
            return parent_translation + Rotation2::new(parent.fetch_rot(lines).to_radians()) * self.object.now_translation(res);
        }
        self.object.now_translation(res)
    }

    pub fn now_transform(&self, res: &Resource, lines: &[JudgeLine]) -> Matrix {
        Rotation2::new(self.fetch_rot(lines).to_radians())
            .to_homogeneous()
            .append_translation(&self.fetch_pos(res, lines))
    }

    pub(crate) fn render_task<'a>(&'a self, res: &Resource, lines: &[JudgeLine]) -> LineRenderTask<'a> {
        LineRenderTask {
            notes: &self.notes,
            cache: &self.cache,
            ctrl: self.ctrl_obj.borrow().clone(),
            model: res.model_stack.last().unwrap() * self.now_transform(res, lines),
            alpha: self.object.alpha.now_opt().unwrap_or(1.0) * res.alpha,
            line_height: self.height.now() as f64,
            show_below: self.show_below,
            incline_sin: self.incline.now_opt().map(|it| it.to_radians().sin()).unwrap_or_default(),
        }
    }

    pub fn render(&self, ui: &mut Ui, res: &mut Resource, lines: &[JudgeLine], bpm_list: &mut BpmList, settings: &ChartSettings, id: usize) {
        self.render_inner(ui, res, lines, bpm_list, settings, id, None);
    }

    pub(crate) fn render_prepared(
        &self,
        ui: &mut Ui,
        res: &mut Resource,
        lines: &[JudgeLine],
        bpm_list: &mut BpmList,
        settings: &ChartSettings,
        id: usize,
        buffer: &LineRenderBuffer,
    ) {
        self.render_inner(ui, res, lines, bpm_list, settings, id, Some(buffer));
    }

    fn render_inner(
        &self,
        ui: &mut Ui,
        res: &mut Resource,
        lines: &[JudgeLine],
        bpm_list: &mut BpmList,
        settings: &ChartSettings,
        id: usize,
        buffer: Option<&LineRenderBuffer>,
    ) {
        let alpha = self.object.alpha.now_opt().unwrap_or(1.0) * res.alpha;
        let color = self.color.now_opt();
        let line_scaled = (self.object.scale.1.now() - 1.).abs() > 1e-4;
        res.with_model(self.now_transform(res, lines), |res| {
            if res.config.chart_debug {
                res.apply_model(|_| {
                    ui.text(id.to_string()).pos(0., -0.01).anchor(0.5, 1.).size(0.8).draw();
                });
            }
            res.with_model(self.object.now_scale(Vector::default()), |res| {
                res.apply_model(|res| match &self.kind {
                    JudgeLineKind::Normal => {
                        let mut color = color.unwrap_or(res.judge_line_color);
                        color.a *= alpha.max(0.0);
                        let len = res.info.line_length;
                        draw_line(-len, 0., len, 0., if line_scaled { 0.0076 } else { 0.01 }, color);
                    }
                    JudgeLineKind::Texture(texture, _) => {
                        let mut color = color.unwrap_or(WHITE);
                        color.a = alpha.max(0.0);
                        if color.a == 0.0 {
                            return;
                        }
                        let hf = vec2(texture.width(), texture.height());
                        draw_texture_ex(
                            &**texture,
                            -hf.x / 2.,
                            -hf.y / 2.,
                            color,
                            DrawTextureParams {
                                dest_size: Some(hf),
                                flip_y: true,
                                ..Default::default()
                            },
                        );
                    }
                    JudgeLineKind::TextureGif(anim, frames, _) => {
                        let t = anim.now_opt().unwrap_or(0.0);
                        let frame = frames.get_prog_frame(t);
                        let mut color = color.unwrap_or(WHITE);
                        color.a = alpha.max(0.0);
                        let hf = vec2(frame.width(), frame.height());
                        draw_texture_ex(
                            &**frame,
                            -hf.x / 2.,
                            -hf.y / 2.,
                            color,
                            DrawTextureParams {
                                dest_size: Some(hf),
                                flip_y: true,
                                ..Default::default()
                            },
                        );
                    }
                    JudgeLineKind::Text(anim) => {
                        let mut color = color.unwrap_or(WHITE);
                        color.a = alpha.max(0.0);
                        let now = anim.now();
                        res.apply_model_of(&Matrix::identity().append_nonuniform_scaling(&Vector::new(1., -1.)), |_| {
                            ui.text(&now).pos(0., 0.).anchor(0.5, 0.5).size(1.).color(color).multiline().draw();
                        });
                    }
                    JudgeLineKind::Paint(anim, state) => {
                        let mut color = color.unwrap_or(WHITE);
                        color.a = alpha.max(0.0) * 2.55;
                        let mut gl = unsafe { get_internal_gl() };
                        let mut guard = state.borrow_mut();
                        let vp = get_viewport();
                        let pass = guard.0.get_or_insert_with(|| render_target(vp.2 as _, vp.3 as _))
                            .render_pass.raw_miniquad_id();
                        gl.flush();
                        let old_pass = gl.quad_gl.get_active_render_pass();
                        gl.quad_gl.render_pass(Some(pass));
                        gl.quad_gl.viewport(None);
                        let size = anim.now();
                        if size <= 0. {
                            if guard.1 {
                                clear_background(Color::default());
                                guard.1 = false;
                            }
                        } else {
                            ui.fill_circle(0., 0., size / vp.2 as f32 * 2., color);
                            guard.1 = true;
                        }
                        gl.flush();
                        gl.quad_gl.render_pass(old_pass);
                        gl.quad_gl.viewport(Some(vp));
                    }
                })
            });
            if let JudgeLineKind::Paint(_, state) = &self.kind {
                let guard = state.borrow_mut();
                if guard.1 {
                    let tex = &guard.0.as_ref().unwrap().texture;
                    let top = 1. / res.aspect_ratio;
                    draw_texture_ex(
                        tex,
                        -1.,
                        -top,
                        WHITE,
                        DrawTextureParams {
                            dest_size: Some(vec2(2., top * 2.)),
                            ..Default::default()
                        },
                    );
                }
            }
            if let Some(buffer) = buffer {
                res.note_buffer.borrow_mut().append(&buffer.notes.borrow());
                *self.ctrl_obj.borrow_mut() = buffer.ctrl.clone();
                if buffer.bpm_queried {
                    *bpm_list = buffer.bpm.clone();
                }
                return;
            }
            let mut config = RenderConfig {
                settings,
                ctrl_obj: &mut self.ctrl_obj.borrow_mut(),
                line_height: self.height.now() as f64,
                appear_before: f64::INFINITY,
                draw_below: self.show_below,
                incline_sin: self.incline.now_opt().map(|it| it.to_radians().sin()).unwrap_or_default(),
            };
            if alpha < 0.0 {
                if !settings.pe_alpha_extension {
                    return;
                }
                let w = (-alpha).floor() as u32;
                match w {
                    1 => {
                        return;
                    }
                    2 => {
                        config.draw_below = false;
                    }
                    w if (100..1000).contains(&w) => {
                        config.appear_before = (w as f64 - 100.) / 10.;
                    }
                    w if (1000..2000).contains(&w) => {
                        // TODO unsupported
                    }
                    _ => {}
                }
            }
            let (vw, vh) = (1.1, 1.);
            let p = [
                res.screen_to_world(Point::new(-vw, -vh)),
                res.screen_to_world(Point::new(-vw, vh)),
                res.screen_to_world(Point::new(vw, -vh)),
                res.screen_to_world(Point::new(vw, vh)),
            ];
            let height_above = p[0].y.max(p[1].y.max(p[2].y.max(p[3].y))) * res.aspect_ratio;
            let height_below = -p[0].y.min(p[1].y.min(p[2].y.min(p[3].y))) * res.aspect_ratio;
            let agg = res.config.aggressive;
            for note in self.notes.iter().take(self.cache.not_plain_count).filter(|it| it.above) {
                note.render(res, &mut config, bpm_list);
            }
            for index in &self.cache.above_indices {
                let speed = self.notes[*index].speed;
                let limit = height_above as f64 / speed;
                for note in self.notes[*index..].iter() {
                    if !note.above || speed != note.speed {
                        break;
                    }
                    if agg && note.height - config.line_height + note.object.translation.1.now() as f64 > limit {
                        break;
                    }
                    note.render(res, &mut config, bpm_list);
                }
            }
            res.with_model(Matrix::identity().append_nonuniform_scaling(&Vector::new(1.0, -1.0)), |res| {
                for note in self.notes.iter().take(self.cache.not_plain_count).filter(|it| !it.above) {
                    note.render(res, &mut config, bpm_list);
                }
                for index in &self.cache.below_indices {
                    let speed = self.notes[*index].speed;
                    let limit = height_below as f64 / speed;
                    for note in self.notes[*index..].iter() {
                        if speed != note.speed {
                            break;
                        }
                        if agg && note.height - config.line_height + note.object.translation.1.now() as f64 > limit {
                            break;
                        }
                        note.render(res, &mut config, bpm_list);
                    }
                }
            });
        });
    }
}
