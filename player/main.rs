mod audio_fx;
mod captions;
mod preferences;
mod session;
use session::{Move, Positions, Queue};
mod mjpeg;
mod music;
mod native;
mod pacing;
mod pcm16;
#[cfg(windows)]
mod playback_timer;
mod qtrle;
mod scale420;
#[cfg(target_arch = "x86_64")]
mod software_rgb;
mod theme;
#[cfg(windows)]
mod track_menu;
mod wave;

#[cfg(windows)]
mod subtitle_loader;
mod yuv;
use std::{
    ffi::{c_void, CString},
    path::Path,
    time::Instant,
};
type Ptr = *mut c_void;
mod engine;
#[allow(warnings)]
#[cfg_attr(windows, path = "win.rs")]
#[cfg_attr(not(windows), path = "linux.rs")]
mod ffi;
use engine::*;
struct Track(Ptr);
impl Drop for Track {
    fn drop(&mut self) {
        unsafe { track_free(self.0) }
    }
}
fn string(s: &str) -> CString {
    CString::new(s).unwrap_or_else(|_| CString::new(s.replace('\0', "")).unwrap())
}
fn stamp(t: f64) -> String {
    let s = t as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}
fn clamp(t: f64, total: f64) -> f64 {
    t.clamp(0., if total > 0. { total } else { f64::MAX })
}
#[cfg(test)]
unsafe fn play(path: &Path) -> Result<(), &'static str> {
    let _display = native::vkweb::DisplayLifetime;
    let mut queue = Queue::load(vec![path.to_owned()]).ok_or("Нет файла")?;
    play_one(path, &mut queue, &mut preferences::Audio::load()).map(|_| ())
}
unsafe fn play_one(
    path: &Path,
    queue: &mut Queue,
    equalizer: &mut preferences::Audio,
) -> Result<Move, &'static str> {
    let mut next = Move::Stop;
    let opened = Instant::now();
    let mut first_picture = None;
    let mut clock_start = None;
    let mut worst_picture = 0;
    let mut late_presentations = 0u64;
    let mut peak_present = 0.0f64;
    let mut ahead = 0.0f64;
    let mut late_count = 0u64;
    let mut paced_count = 0u64;
    let mut over_one = 0u64;
    let mut pace = pacing::Pacer::default();
    let file = string(&path.to_string_lossy());
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut music = music::Music::open(path);
    let mut video = Track(std::ptr::null_mut());
    let mut audio = Track(std::ptr::null_mut());
    let hw = std::env::var_os("WV_SOFTWARE").is_none();
    let mut rust_container = false;
    let mut tracks = native::Selection::default();
    let mut active = 0usize;
    // A successfully opened music stream already owns its parser and decoder.
    // Avoid probing the same album track as a movie as well.
    if let Some((v, a, choices)) = music.is_none().then(|| open_choices(path)).flatten() {
        tracks = choices;
        video = Track(v);
        audio = Track(a);
        rust_container = true;
    }
    let local_audio = local_sound(audio.0);
    let rust_audio = music.is_some() || local_audio.is_some();
    let has_video = !video.0.is_null();
    let has_audio = music.is_some() || !audio.0.is_null();
    if !has_video && !has_audio {
        return Err("Нет поддерживаемых дорожек");
    }
    let mut total = music
        .as_ref()
        .map_or_else(|| duration(video.0).max(duration(audio.0)), |m| m.length);
    total = tracks.total.unwrap_or(total);
    let vulkan_screen = hw && has_video && rust_container && request_vulkan_screen(video.0);
    if init_player(file.as_ptr(), video.0, vulkan_screen) == 0 {
        return Err("Не удалось создать окно");
    }
    if queue.full && has_video {
        fullscreen();
    }
    if queue.on_top {
        pin_window(true);
    }
    if hw && rust_container {
        select_acceleration(video.0);
    }
    if !tracks.indexing() {
        begin_preview(video.0, path);
    }
    let sound = if let Some(m) = music.as_mut() {
        m.configure(speaker_count());
        if sound_format(m.rate as i32, m.channels(), m.format) != 0 {
            true
        } else {
            m.configure(2);
            if sound_format(m.rate as i32, m.channels(), m.format) != 0 {
                true
            } else if m.format != music::Format::Int16 {
                music = music::Music::open_mode(path, false);
                music
                    .as_ref()
                    .is_some_and(|s| sound_open(s.rate as i32, s.channels()) != 0)
            } else {
                false
            }
        }
    } else {
        has_audio && open_track_audio(audio.0)
    };
    if !sound && !has_video {
        return Err("Нет устройства вывода звука");
    }
    let mut subs = if has_video {
        captions::external(path)
    } else {
        Vec::new()
    };
    let mut selected = usize::from(!subs.is_empty());
    let mut external_count = subs.len();
    subs.append(&mut tracks.subtitles);
    let mut offset = 0i32;
    set_delay(offset);
    if selected > 0 {
        subtitle(subs[0].1.as_ptr())
    }
    if !tracks.labels.is_empty() || !subs.is_empty() {
        eprintln!(
            "sound_tracks={} subtitles={}",
            tracks.labels.len(),
            subs.len()
        )
    }
    let mut extra_frames = 0u64;
    let mut jpeg_frames = 0u64;
    let mut qtrle_frames = 0u64;
    let (mut av1_frames, mut vp9_frames, mut nv_frames) = (0u64, 0u64, 0u64);
    let mut direct_nv = 0u64;
    let mut last_video_kind = 0;
    let mut avc_frames = 0u64;
    let mut d3d_frames = 0u64;
    let mut vk_frames = 0u64;
    let mut vk_hevc = 0u64;
    let (mut vk_av1, mut vk_vp9) = (0u64, 0u64);
    let mut bitmap_frames = 0u64;

    let mut v_end = !has_video;
    let mut a_end = !sound;
    let mut audio_failed = tracks.audio_unavailable || (has_audio && !sound);
    let mut auto_switched = false;
    let mut pending = None;
    let mut stage = Stage::new();
    let mut staged_count = 0u64;
    let mut stage_peak = 0.0f64;
    let mut pos = 0.;
    let mut target = 0.;
    let mut volume = queue.volume;
    let mut previous = queue.previous;
    let mut positions = Positions::open(path, total);
    let mut resume = positions.resume;
    let english = theme::english();
    set_marks(&positions.marks, total);
    let mut paused = false;
    let mut dirty = true;
    let mut ui = true;
    let mut last = Instant::now();
    let mut start = last;
    let mut base = 0.;
    let mut second = u64::MAX;

    let mut loop_a = None;
    let mut loop_b = None;
    let mut step = false;
    let mut wait = 0;
    let mut started = false;
    let mut frames = 0u64;
    let mut audio_blocks = 0u64;
    let mut cache: f64 = if timed_video(video.0) {
        0.40
    } else if has_video {
        0.16
    } else {
        0.28
    };
    let mut last_refill = Instant::now();
    let mut audio_clock = 0.;
    let mut audio_valid = false;
    let mut delayed_seek: Option<f64> = None;
    let mut index_stall = false;
    let mut seek_preview = false;
    // While over_controls, freeze the audio clock and remember whether to
    // resume. The thumb follows every move, decoder seeks are rate limited.
    let mut scrub: Option<(bool, f64, Instant)> = None;
    let timed = timed_video(video.0);
    #[cfg(windows)]
    let frame_timer = playback_timer::PlaybackTimer::new(timed);
    let mut starved = false;
    let mut underruns = 0u64;
    let mut worst_decode = 0.0f64;
    let mut worst_upload = 0.0f64;
    let mut worst_draw = 0.0f64;
    let mut worst_event = 0.0f64;
    let mut peak_late = 0.0f64;
    // Prepare textures shortly before their display time. A bounded,
    // smoothed estimate avoids an extra refresh on slower renderers.
    let mut upload_lead = 0.001f64;
    loop {
        #[cfg(test)]
        if frames >= 100 && std::env::var_os("WV_START_CHECK").is_some() {
            break;
        }
        let mut displayed_pts = None;
        let mut staged = false;
        let mut fraction = 0.;
        let polling = Instant::now();
        #[cfg(windows)]
        let event_wait = if started && !paused && wait > 0 && stage.ready() {
            // Avoid rounding AV1/VP9 timestamps to whole milliseconds.
            if ffi::SDL_HasEvents(ffi::SDL_FIRSTEVENT, ffi::SDL_LASTEVENT) != 0
                || frame_timer.wait(
                    pending.unwrap_or(pos) - base - start.elapsed().as_secs_f64() - pace.lead(),
                )
            {
                0
            } else {
                wait
            }
        } else {
            wait
        };
        #[cfg(not(windows))]
        let event_wait = if started && !paused && wait > 0 && stage.ready() {
            // Keep SDL interruptible for most of the wait, then finish with
            // a sub-millisecond resolution timer, without busy polling.
            let remaining =
                pending.unwrap_or(pos) - base - start.elapsed().as_secs_f64() - pace.lead();
            if remaining > 0.009 {
                ((remaining - 0.006) * 1000.).floor().min(30.) as i32
            } else {
                if remaining > 0.
                    && ffi::SDL_HasEvents(ffi::SDL_FIRSTEVENT, ffi::SDL_LASTEVENT) == 0
                {
                    std::thread::sleep(std::time::Duration::from_secs_f64(remaining));
                }
                0
            }
        } else {
            wait
        };
        let key = event(if index_stall { 35 } else { event_wait }, &mut fraction);
        dirty |= update_preview(total);
        dirty |= tracks.poll_text(&mut subs);
        if started && !paused && wait >= 0 {
            worst_event = worst_event.max(polling.elapsed().as_secs_f64() - wait as f64 / 1000.);
        }
        if !paused && started && !index_stall {
            pos = base + start.elapsed().as_secs_f64();
            let remaining = buffered();
            if audio_valid && remaining > 0.0 && !stage.ready() {
                let diff = audio_clock - remaining - pos;
                // SDL reports audio in device-sized blocks. Smooth the
                // quantization instead of advancing half a frame at once.
                if diff.abs() > 0.025 && diff.abs() < 0.75 {
                    let correction = if timed {
                        (diff * 0.1).clamp(-0.002, 0.002)
                    } else {
                        diff
                    };
                    base += correction;
                    pos += correction;
                }
            }
            if sound && !a_end && remaining == 0. {
                if !starved {
                    underruns += 1;
                    starved = true;
                }
            } else {
                starved = false;
            }
            if !a_end && remaining <= 0.001 && last_refill.elapsed().as_secs_f64() > 0.1 {
                cache = (cache + 0.08).min(0.65);
                last_refill = Instant::now();
            }
        }
        let mut jump = resume.take();
        if key != 0 {
            last = Instant::now();
            // Plain motion over the image need not invalidate a staged frame.
            dirty |= !ui || key != 'u' as i32;
            ui = true;
            let action = char::from_u32(key as u32).unwrap_or_default();
            #[allow(unused_mut)]
            let mut command = match action {
                't' | 'T' if tracks.audio.len() > 1 => 100 + (active + 1) % tracks.audio.len(),
                'j' | 'J' if !subs.is_empty() => 200 + (selected + 1) % (subs.len() + 1),
                '[' => 301,
                ']' => 302,
                'k' => 303,
                'P' => 410,
                'N' => 411,
                'n' => 412,
                'l' => 413,
                'i' => 414,
                ',' => 415,
                '/' => 416,
                'x' if sound => {
                    500 + (preferences::PROFILES
                        .iter()
                        .position(|&v| v == audio_fx::preset())
                        .unwrap_or(0)
                        + 1)
                        % 5
                }
                _ if key == ffi::SDLK_F11 as i32 => 418,
                _ => 0,
            };
            #[cfg(windows)]
            if action == 'p' || (matches!(action, 'T' | 'J') && has_video) {
                pause_audio(1);
                let before = Instant::now();
                if action == 'p' {
                    queue.expand();
                }
                command = track_menu::show(
                    &tracks.labels,
                    active,
                    &subs,
                    selected,
                    offset,
                    action,
                    has_video,
                    queue,
                    &positions,
                    sound,
                );
                start += before.elapsed();
                if started && !paused {
                    pause_audio(0)
                }
            }
            #[cfg(windows)]
            if command == track_menu::COLORS || key == ffi::SDLK_F12 as i32 {
                if let Err(error) = theme::edit() {
                    alert(string(&format!("Не удалось открыть настройки цвета. {error}")).as_ptr());
                }
            }
            let mut files = if action == 'D' {
                take_drop()
            } else {
                Vec::new()
            };
            #[cfg(windows)]
            if matches!(action, 'O' | 'S') || matches!(command, 419 | 420) {
                pause_audio(1);
                let before = Instant::now();
                if action == 'S' || command == 420 {
                    if let Some(path) = track_menu::save_playlist_as() {
                        queue.expand();
                        if let Err(e) = queue.save_list(&path) {
                            let msg = if english {
                                "Cannot save the local .m3u8 playlist"
                            } else {
                                "Не удалось сохранить локальный список .m3u8"
                            };
                            alert(string(&format!("{msg}. {e}")).as_ptr());
                        }
                    }
                } else {
                    files = track_menu::choose_files();
                }
                start += before.elapsed();
                if started && !paused {
                    pause_audio(0);
                }
            }
            if !files.is_empty() {
                let mut first = None;
                for file in files.drain(..) {
                    if has_video && captions::is_subtitle(&file) {
                        if let Some(track) = captions::one(&file) {
                            if external_count < 32 && subs.len() < 99 {
                                subs.insert(external_count, track);
                                external_count += 1;
                                command = 200 + external_count;
                                offset = 0;
                                set_delay(0);
                            }
                        } else {
                            alert(
                                string(if english {
                                    "Cannot read subtitles. Check the file format and encoding."
                                } else {
                                    "Не удалось прочитать субтитры. Проверьте формат и кодировку."
                                })
                                .as_ptr(),
                            );
                        }
                    } else if let Some(i) = queue.append(&file) {
                        first.get_or_insert(i);
                    }
                }
                if let Some(i) = first {
                    next = Move::Go(i);
                    break;
                }
            }
            match command {
                410 | 411 => {
                    queue.expand();
                    if let Some(i) = queue.neighbor(command == 411) {
                        next = Move::Go(i);
                        break;
                    }
                }
                412 => {
                    if !queue.auto {
                        queue.expand();
                    }
                    queue.auto = !queue.auto;
                    if queue.auto {
                        queue.repeat = false;
                    }
                }
                413 => queue.repeat = !queue.repeat,
                414 if total > 0. => {
                    if positions.toggle(pos).is_err() {
                        alert(
                            string(if english {
                                "Cannot save bookmark. Up to 32 per file."
                            } else {
                                "Не удалось сохранить закладку. До 32 на файл."
                            })
                            .as_ptr(),
                        );
                    }
                    set_marks(&positions.marks, total);
                }
                415 | 416 => jump = positions.jump(pos, command == 416),
                417 => jump = Some(0.),
                418 => {
                    queue.on_top = !queue.on_top;
                    pin_window(queue.on_top);
                }
                500..=505 | 600..=751 if sound => {
                    if let Err(e) = equalizer.command(command) {
                        eprintln!("Audio settings: {e}");
                    }
                }
                800..=831 => {
                    jump = positions
                        .marks
                        .get(command - 800)
                        .map(|&ms| ms as f64 / 1000.)
                }
                i if i >= 1000
                    && i - 1000 != queue.at
                    && queue.files.get(i - 1000).is_some_and(|p| p.is_file()) =>
                {
                    next = Move::Go(i - 1000);
                    break;
                }
                100..=123 if sound && (command - 100 != active || audio_failed) => {
                    let changed = switch_audio(audio.0, &mut tracks, &mut active, command - 100);
                    eprintln!("audio_selected={} changed={changed}", active + 1);
                    total = tracks
                        .total
                        .unwrap_or_else(|| duration(video.0).max(duration(audio.0)));
                    // Reset just the device clock. A language change must not
                    // rebuild video references or restart the GPU decoder.
                    pause_audio(1);
                    clear_audio();
                    audio_failed = seek_to(audio.0, pos) == 0;
                    auto_switched = false;
                    audio_valid = false;
                    a_end = audio_failed;
                    started = false;
                    base = pos;
                    target = pos;
                }
                200..=299 if command - 200 <= subs.len() => {
                    selected = command - 200;
                    subtitle(if selected == 0 {
                        std::ptr::null()
                    } else {
                        subs[selected - 1].1.as_ptr()
                    });
                    eprintln!("subtitle_selected={selected}");
                }
                301..=303 => {
                    offset = match command {
                        301 => offset - 100,
                        302 => offset + 100,
                        _ => 0,
                    }
                    .clamp(-60000, 60000);
                    set_delay(offset)
                }
                _ => {}
            }
            let old_volume = volume;
            match action {
                'q' => break,
                'E' if total > 0. => jump = Some((total - 10.).max(0.)),
                '{' => jump = Some(pos - 30.),
                '}' => jump = Some(pos + 30.),
                '(' => jump = Some(pos - 1.),
                ')' => jump = Some(pos + 1.),
                'f' => fullscreen(),
                ' ' => {
                    paused = !paused;
                    // After stepping or seeking while paused the next picture
                    // may require a new reference chain. Prime before audio.
                    if !paused && timed && !v_end && pending.is_none() {
                        started = false;
                    }
                    base = pos;
                    start = last;
                    pause_audio((paused || !started) as i32)
                }
                '0'..='9' if total > 0. => jump = Some(total * (action as u8 - b'0') as f64 / 10.),
                '<' => jump = Some(pos - 5.),
                '>' => jump = Some(pos + 5.),
                's' => {
                    if let Some((was_paused, ..)) = scrub.take() {
                        paused = was_paused;
                    }
                    jump = Some(total * fraction);
                }
                '+' => volume = (volume + 5).min(100),
                '-' => volume = (volume - 5).max(0),
                'v' => volume = (fraction.clamp(0., 1.) * 100.).round() as i32,
                'm' => {
                    if volume == 0 {
                        volume = previous
                    } else {
                        previous = volume;
                        volume = 0
                    }
                }
                'a' => {
                    loop_a = Some(pos);
                    loop_b = None
                }
                'b' => {
                    if loop_a.is_some_and(|a| pos > a + 0.1) {
                        loop_b = Some(pos)
                    }
                }
                'c' => {
                    loop_a = None;
                    loop_b = None
                }
                '.' if !v_end => {
                    pause_audio(1);
                    paused = true;
                    step = true
                }
                _ => {}
            }
            queue.volume = volume;
            queue.previous = previous;
            if volume == 0 && old_volume != 0 {
                audio_fx::reset();
            }
        }
        if let Some(x) = scrubbing() {
            let (_, previous_x, preview) = scrub.get_or_insert_with(|| {
                pause_audio(1);
                let was = paused;
                paused = true;
                step = false;
                (was, x, Instant::now())
            });
            if has_video && total > 0. && *previous_x != x && preview.elapsed().as_millis() >= 90 {
                *previous_x = x;
                *preview = Instant::now();
                jump = Some(total * x);
            }
        } else if jump.is_none() && loop_b.is_some_and(|b| pos >= b) {
            jump = loop_a
        }
        if tracks.indexing() {
            let edge = duration(video.0).min(if sound { duration(audio.0) } else { f64::MAX }) - 2.;
            if let Some(at) = jump {
                delayed_seek = None;
                if at > edge {
                    delayed_seek = Some(at);
                    jump = None;
                }
            }
            if index_stall {
                start = Instant::now();
                base = pos;
            }
            if extend_index(video.0, audio.0, &mut tracks, active)
                .ok_or("Не удалось дочитать индекс MKV")?
            {
                let old = subs.get(selected.wrapping_sub(1)).map(|s| s.0.clone());
                subs.truncate(external_count);
                subs.append(&mut tracks.subtitles);
                if selected > external_count {
                    selected = old
                        .and_then(|name| subs.iter().position(|s| s.0 == name))
                        .map_or(0, |i| i + 1);
                    subtitle(if selected == 0 {
                        std::ptr::null()
                    } else {
                        subs[selected - 1].1.as_ptr()
                    });
                }
                let complete = !tracks.indexing();
                if complete {
                    total = duration(video.0).max(duration(audio.0));
                    tracks.total = None;
                    set_marks(&positions.marks, total);
                    #[cfg(test)]
                    eprintln!("indexed_ms={}", opened.elapsed().as_millis());
                    begin_preview(video.0, path);
                    update_preview(total);
                }
                let available =
                    duration(video.0).min(if sound { duration(audio.0) } else { f64::MAX });
                if complete || delayed_seek.is_some_and(|at| at <= available - 2.) {
                    if let Some(at) = delayed_seek.take() {
                        jump = Some(at);
                    }
                }
                second = u64::MAX;
                // Software prefetchers retain an Arc to the original prefix.
                if !using_vulkan(video.0) && jump.is_none() {
                    jump = Some(pos);
                }
                if index_stall && started && !paused {
                    pause_audio(0);
                }
                index_stall = false;
                dirty = true;
            } else if pos >= edge && jump.is_none() {
                // A slow disk must not block the window thread at the end of
                // the prefix. Keep pumping close, keyboard and pointer input.
                index_stall = true;
                pause_audio(1);
                stage.cancel();
                title(string(&format!("{} · Чтение MKV {}%", name, tracks.progress())).as_ptr());
                continue;
            } else {
                index_stall = false;
            }
        }
        if let Some(to) = jump {
            target = clamp(to, total);
            pace = pacing::Pacer::default();
            audio_valid = false;
            if total > 0. {
                target = target.min((total - 0.05).max(0.));
            }
            seek_preview = paused;
            if has_video && seek_to(video.0, target) == 0 {
                return Err("Не удалось перемотать видео");
            }
            // A preview is silent. Only seek and refill the audio decoder
            // once, when the user releases the timeline.
            if sound && scrub.is_none() {
                audio_failed = !music
                    .as_mut()
                    .map_or_else(|| seek_to(audio.0, target) != 0, |m| m.seek(target));
                if audio_failed && !has_video {
                    return Err("Не удалось перемотать звук");
                }
            }
            pause_audio(1);
            clear_audio();
            started = false;
            pending = None;
            pos = target;
            base = target;
            v_end = !has_video;
            a_end = !sound || audio_failed || scrub.is_some();
            step = paused && has_video;
            dirty = true;
        }
        if ui && !paused && last.elapsed().as_secs_f64() > 2. && !stage.ready() && !over_controls()
        {
            ui = false;
            dirty |= !timed || v_end;
        }
        if dirty || step || paused {
            stage.cancel();
        }
        if !paused || step || !started {
            // With a safe amount of audio already queued, give an imminent
            // presentation priority. Refill immediately after the swap.
            let due =
                started && !paused && stage.ready() && pending.is_some_and(|p| p - pos <= 0.005);
            for _ in 0..24 {
                if a_end || buffered() >= if due { cache * 0.5 } else { cache } {
                    break;
                }
                if let Some(m) = music.as_mut() {
                    match m.pump(volume) {
                        Ok(queued) => a_end = !queued,
                        Err(()) => return Err("Ошибка декодирования музыки"),
                    }
                } else {
                    let mut pts = 0.;
                    match decode(audio.0, &mut pts) {
                        0 => a_end = true,
                        -1 if has_video => {
                            // Try later tracks once, in file order. Reopening
                            // the same failed tracks in a loop would stall video.
                            audio_valid = false;
                            second = u64::MAX;
                            let replacement = (active + 1..tracks.audio.len()).any(|to| {
                                switch_audio(audio.0, &mut tracks, &mut active, to)
                                    && seek_to(audio.0, pos) != 0
                            });
                            if replacement {
                                eprintln!("audio_fallback={}", active + 1);
                                auto_switched = true;
                                audio_failed = false;
                                target = pos;
                                base = pos;
                                started = false;
                                continue;
                            }
                            // Drain any queued samples, then use the monotonic
                            // video clock. A seek or explicit switch retries audio.
                            eprintln!("audio_unavailable=decode");
                            a_end = true;
                            audio_failed = true;
                            break;
                        }
                        -1 => return Err("Ошибка звуковой дорожки"),
                        _ if pts + 0.012 < target => continue,
                        _ => {
                            let before = buffered();
                            let queued = enqueue(audio.0, volume);
                            if queued == 0 {
                                if !has_video {
                                    return Err("Ошибка вывода звука");
                                }
                                eprintln!("audio_unavailable=output");
                                clear_audio();
                                audio_valid = false;
                                audio_failed = true;
                                a_end = true;
                                second = u64::MAX;
                                break;
                            }
                            audio_clock = pts + buffered() - before;
                            audio_valid = true;
                        }
                    }
                }
                if !a_end {
                    audio_blocks += 1
                }
            }
            for _ in 0..12 {
                if v_end {
                    break;
                }
                if pending.is_none() {
                    let mut pts = 0.;
                    let before = Instant::now();
                    let result = decode(video.0, &mut pts);
                    if started && !paused {
                        worst_decode = worst_decode.max(before.elapsed().as_secs_f64());
                    }
                    match result {
                        0 => {
                            v_end = true;
                            break;
                        }
                        -1 if hevc(video.0) => {
                            return Err(
                                "Для HEVC нужен совместимый профиль Vulkan Video или NVIDIA NVDEC",
                            )
                        }
                        -1 => return Err("Ошибка декодирования видео"),
                        _ => pending = Some(pts),
                    }
                }
                let pts = pending.unwrap();
                // Decode and upload can span most of a refresh period. Avoid
                // waiting the same time twice after doing that work.
                if started && !paused {
                    pos = base + start.elapsed().as_secs_f64();
                }
                // A silent movie has no device clock to catch up with.
                // Do not discard its frames after a slow window repaint.
                if pts + 0.001 < target || (sound && !timed && !step && pts < pos - 0.1) {
                    pending = None;
                    continue;
                }
                if timed && started && !paused && !step {
                    peak_late = peak_late.max(pos - pts);
                    // Present late pictures without stopping the audio clock.
                }
                // Use the slack before the next presentation rather than
                // doing conversion, upload and drawing at its deadline.
                if timed
                    && started
                    && !dirty
                    && !paused
                    && !step
                    && !stage.ready()
                    && pts - pos > 0.004
                {
                    let preparation = Instant::now();
                    stage.prepare(video.0, pts, total, ui, volume);
                    stage_peak = stage_peak.max(preparation.elapsed().as_secs_f64());
                    pos = base + start.elapsed().as_secs_f64();
                }
                let lead = if stage.ready() {
                    pace.lead()
                } else if timed && started && !paused {
                    upload_lead
                } else {
                    0.002
                };
                if !step && pts > pos + lead {
                    break;
                }
                let before = Instant::now();
                let kind = if let Some(kind) = stage.activate() {
                    staged = true;
                    staged_count += 1;
                    kind
                } else {
                    upload(video.0)
                };
                if started && !paused && !staged {
                    let upload_time = before.elapsed().as_secs_f64();
                    worst_upload = worst_upload.max(upload_time);
                    if timed && !step {
                        upload_lead = (0.875 * upload_lead + 0.125 * (upload_time + 0.0007))
                            .clamp(0.0008, 0.006);
                        let left = pts - base - start.elapsed().as_secs_f64();
                        if left > 0.001 {
                            std::thread::sleep(std::time::Duration::from_secs_f64(
                                (left - 0.0006).min(0.006),
                            ));
                        }
                    }
                }
                if kind == 15 {
                    vk_hevc += 1;
                }
                if kind == 13 {
                    vk_av1 += 1;
                }
                if kind == 14 {
                    vk_vp9 += 1;
                }
                if kind == 8 {
                    av1_frames += 1
                }
                if kind == 9 {
                    vp9_frames += 1
                }
                if kind != last_video_kind {
                    second = u64::MAX;
                    last_video_kind = kind
                }
                if kind == 11 {
                    direct_nv += 1
                }
                if kind == 10 || kind == 11 {
                    nv_frames += 1
                }
                if kind == 7 {
                    vk_frames += 1;
                }
                if kind == 6 {
                    d3d_frames += 1;
                }
                if kind == 5 {
                    avc_frames += 1;
                }
                if kind == 4 {
                    bitmap_frames += 1;
                }
                if kind == 3 {
                    qtrle_frames += 1;
                }
                if kind == 16 {
                    extra_frames += 1;
                }
                if kind == 2 {
                    jpeg_frames += 1;
                }
                if kind == 0 {
                    return Err("Ошибка вывода кадра");
                }
                if timed && started && !paused && !step {
                    displayed_pts = Some(pts);
                }
                frames += 1;
                pending = None;
                dirty = true;
                if step {
                    step = false;
                    pos = pts;
                    base = pos;
                    audio_valid = false;
                    if seek_preview {
                        seek_preview = false;
                        break;
                    }
                    if sound {
                        clear_audio();
                        target = pos;
                        audio_failed = !music
                            .as_mut()
                            .map_or_else(|| seek_to(audio.0, pos) != 0, |m| m.seek(pos));
                        a_end = audio_failed;
                    }
                }
                break;
            }
        }
        // Updating the window caption doesn't change an existing video
        // texture. Preserve a staged picture across whole-second changes.
        dirty |= !has_video && second != pos as u64;
        if dirty && !staged {
            stage.cancel();
        }
        if dirty {
            let before = Instant::now();
            if staged && !vulkan_screen_active() {
                stage.present();
            } else if !draw(video.0, pos, total, paused as i32, ui as i32, volume) {
                return Err("Ошибка вывода видео");
            }
            if started && !paused {
                worst_draw = worst_draw.max(before.elapsed().as_secs_f64());
            }
            if frames > 0 && first_picture.is_none() {
                first_picture = Some(opened.elapsed().as_secs_f64());
            }
            // Measure past SDL_RenderPresent too. The original max_late_ms
            // records readiness before texture upload.
            if let Some(pts) = displayed_pts {
                let delay = base + start.elapsed().as_secs_f64() - pts;
                paced_count += 1;
                late_count += u64::from(delay > 0.);
                over_one += u64::from(delay > 0.001);
                ahead = ahead.max(-delay);
                if staged {
                    pace.record(delay);
                }
                if delay > peak_present {
                    peak_present = delay;
                    worst_picture = frames;
                }
                late_presentations += u64::from(delay > 1.0 / 30.0);
            }
            dirty = false
        }
        // Do window-manager work after presentation, never on the deadline.
        if second != pos as u64 || (key != 0 && key != 'u' as i32 && key != 'r' as i32) {
            second = pos as u64;
            let mut label = String::new();
            if queue.files.len() > 1 {
                label.push_str(&format!(" · {}/{}", queue.at + 1, queue.files.len()));
            }
            if queue.repeat {
                label.push_str(if english {
                    " · Repeat"
                } else {
                    " · Повтор"
                });
            } else if queue.auto {
                label.push_str(if english {
                    " · Auto"
                } else {
                    " · Дальше"
                });
            }
            if sound && audio_fx::preset() != audio_fx::Preset::Off {
                label.push_str(&format!(
                    " · EQ {}",
                    preferences::name(audio_fx::preset(), english)
                ));
            }
            if let Some(m) = &music {
                if let Some(codec) = m.name() {
                    label.push_str(&format!(" · {codec}"))
                }
                let format = match m.format {
                    music::Format::Int16 => "S16",
                    music::Format::Int32 => "S32",
                    music::Format::Float => "F32",
                };
                let (hz, ch) = if english {
                    ("Hz", "ch")
                } else {
                    ("Гц", "кан.")
                };
                label.push_str(&format!(
                    " · {} {hz} · {format} · {} {ch}",
                    m.rate,
                    m.channels()
                ));
            }
            if tracks.indexing() {
                label.push_str(&format!(
                    "  · {} MKV {}%",
                    if english { "Reading" } else { "Чтение" },
                    tracks.progress()
                ));
            }
            if audio_failed {
                label.push_str(if english {
                    " · Audio unavailable"
                } else {
                    " · Звук недоступен"
                });
            } else if auto_switched {
                label.push_str(if english {
                    " · Switched audio track"
                } else {
                    " · Звуковая дорожка заменена"
                });
            } else if let Some(codec) = codec_name(audio.0) {
                let layout = match local_sound(audio.0).map(|a| a.1) {
                    Some(8) => "7.1",
                    Some(6) => "5.1",
                    _ => "2.0",
                };
                label.push_str(&format!(" · {codec} → PCM {layout}"));
            }
            if tracks.labels.len() > 1 {
                label.push_str(&format!(
                    "  {} {}/{}",
                    if english { "Audio" } else { "Аудио" },
                    active + 1,
                    tracks.labels.len()
                ))
            }
            if selected > 0 {
                label.push_str(&format!(
                    "  {} {}/{} {offset:+} {}",
                    if english {
                        "Subtitles"
                    } else {
                        "Субтитры"
                    },
                    selected,
                    subs.len(),
                    if english { "ms" } else { "мс" }
                ))
            }
            if output_bits() == 10 {
                label.push_str(if english {
                    " · 10-bit"
                } else {
                    " · 10 бит"
                });
            } else if vulkan_screen {
                label.push_str(if english {
                    " · 8-bit output"
                } else {
                    " · вывод 8 бит"
                });
            }
            title(
                string(&format!(
                    "{}   {} / {}   {}%  {}  {}{label}  — Wanned View",
                    name,
                    stamp(pos),
                    stamp(total),
                    volume,
                    if loop_b.is_some() { "A–B" } else { "" },
                    if last_video_kind == 15 {
                        "HEVC · Vulkan Video"
                    } else if last_video_kind == 13 {
                        "AV1 · Vulkan Video"
                    } else if last_video_kind == 14 {
                        "VP9 · Vulkan Video"
                    } else if last_video_kind == 11 {
                        "NVDEC · VRAM"
                    } else if last_video_kind == 10 {
                        "NVDEC · RAM"
                    } else if last_video_kind == 7 {
                        "H.264 · Vulkan Video"
                    } else if last_video_kind == 6 {
                        "H.264 · D3D11"
                    } else if last_video_kind == 16 {
                        codec_name(video.0).unwrap_or("Video")
                    } else if last_video_kind == 5 {
                        "H.264 · CPU"
                    } else if av1_frames != 0 {
                        "AV1 · CPU"
                    } else if vp9_frames != 0 {
                        "VP9 · CPU"
                    } else {
                        ""
                    }
                ))
                .as_ptr(),
            );
        }
        // A first draw can compile shaders and resolve subtitle fonts.
        // Anchor the clock after presenting it, so this cost does not drop the next frames.
        // Present the first picture immediately, then let the AVC worker
        // prepare the next picture before starting the audio clock.
        let primed = if timed && !paused {
            v_end || pending.is_some()
        } else {
            v_end || frames > 0 || pending.is_some()
        };
        if !started && (a_end || buffered() > 0.) && primed {
            if !paused && timed && !v_end {
                prime_video(video.0);
            }
            if clock_start.is_none() {
                clock_start = Some(opened.elapsed().as_secs_f64());
            }
            started = true;
            start = Instant::now();
            base = pos;
            pause_audio(paused as i32);
        }
        if v_end && a_end && buffered() <= 0. && !paused {
            if loop_b.is_some() {
                pos = loop_b.unwrap();
                base = pos;
                start = Instant::now();
            } else {
                next = Move::End;
                break;
            }
        }
        if started && !paused {
            pos = base + start.elapsed().as_secs_f64();
        }
        wait = if scrubbing()
            .is_some_and(|x| has_video && total > 0. && scrub.is_some_and(|(_, prev, _)| x != prev))
            && !step
        {
            16
        } else if paused && (!step || v_end) {
            if preview_wait() {
                16
            } else if tracks.indexing() {
                50
            } else {
                -1
            }
        } else if !started || (!v_end && pending.is_none()) || (!a_end && buffered() < cache / 2.) {
            0
        } else {
            let cap = if v_end { 80 } else { 30 };
            pending
                .map_or(cap, |p| {
                    ((p - pos
                        - if stage.ready() {
                            pace.lead()
                        } else if timed {
                            upload_lead
                        } else {
                            0.
                        })
                        * 1000.)
                        .round() as i32
                })
                .clamp(1, cap)
        };
    }
    #[cfg(test)]
    eprintln!("output_bits={}", output_bits());
    eprintln!("timed_frames={paced_count} late_frames={late_count} over_1ms={over_one} max_early_ms={:.4} max_delay_ms={:.4}",ahead*1000.,peak_present*1000.);
    eprintln!("frames={frames} audio_blocks={audio_blocks} duration={total:.3} rust_audio={rust_audio} rust_extra={extra_frames} rust_mjpeg={jpeg_frames} rust_qtrle={qtrle_frames} rust_container={rust_container} rust_bitmap={bitmap_frames} rust_h264={avc_frames} rust_av1={av1_frames} rust_vp9={vp9_frames} nvdec={nv_frames} nvdec_vram={direct_nv} d3d11_h264={d3d_frames} vulkan_h264={vk_frames} vulkan_av1={vk_av1} vulkan_vp9={vk_vp9} vulkan_hevc={vk_hevc} underruns={underruns} max_late_ms={:.2} decode_ms={:.2} draw_ms={:.2} upload_ms={:.2} wait_over_ms={:.2} first_ms={:.2} clock_ms={:.2} present_late_ms={:.2} peak_frame={worst_picture} over_33ms={late_presentations} staged={staged_count} stage_peak_ms={:.2}",peak_late*1000.,worst_decode*1000.,worst_draw*1000.,worst_upload*1000.,worst_event*1000.,first_picture.unwrap_or_default()*1000.,clock_start.unwrap_or_default()*1000.,peak_present*1000.,stage_peak*1000.);
    if has_video {
        queue.full = is_full();
    }
    if let Err(error) = positions.save(delayed_seek.unwrap_or(pos), total, next == Move::End) {
        eprintln!("Resume: {error}");
    }
    Ok(next)
}
fn play_queue(input: Vec<std::path::PathBuf>) -> Result<(), &'static str> {
    let _display = native::vkweb::DisplayLifetime;
    let mut queue = Queue::load(input).ok_or("В списке нет доступных локальных файлов")?;
    let mut eq = preferences::Audio::load();
    loop {
        let file = queue.files[queue.at].clone();
        let result = unsafe { play_one(&file, &mut queue, &mut eq) };
        unsafe { finish() }
        let how = match result {
            Ok(v) => v,
            Err(e) if queue.auto && !queue.repeat && queue.at + 1 < queue.files.len() => {
                eprintln!("{} — {e}", file.display());
                Move::End
            }
            Err(e) => return Err(e),
        };
        if !queue.advance(how) {
            return Ok(());
        }
    }
}
fn main() {
    let input = std::env::args_os()
        .skip(1)
        .map(std::path::PathBuf::from)
        .collect::<Vec<_>>();
    if input.is_empty() {
        return;
    }
    if let Err(e) = play_queue(input) {
        eprintln!("{e}");
        unsafe { alert(string(e).as_ptr()) }
        std::process::exit(1);
    }
}
#[test]
#[ignore = "WV_INPUT must be a local playlist"]
fn playlist_check() {
    play_queue(vec![std::path::PathBuf::from(
        std::env::var_os("WV_INPUT").unwrap(),
    )])
    .unwrap();
}
#[test]
fn bounds() {
    assert_eq!(clamp(-1., 3.), 0.);
    assert_eq!(clamp(9., 3.), 3.);
    assert_eq!(stamp(3723.), "01:02:03")
}

#[cfg(all(test, target_os = "linux"))]
mod controls_test;

#[test]
#[ignore = "run alone with WV_INPUT and WV_HIDDEN=1 for real-time presentation metrics"]
fn playback_check() {
    let path = std::path::PathBuf::from(std::env::var_os("WV_INPUT").unwrap());
    unsafe {
        let result = play(&path);
        finish();
        result.unwrap();
    }
}
