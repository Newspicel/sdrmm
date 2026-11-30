use super::*;

fn image(lines: u16) -> DecodedImage {
    DecodedImage {
        source: "probe".into(),
        mode: "Test".to_owned(),
        complete: true,
        lines,
        picture: VideoPicture::grey(2, lines, &vec![7; 2 * usize::from(lines)]),
    }
}

fn unwatched() -> ChannelOutputs {
    let mut out = ChannelOutputs::default();
    out.set_video_wanted(false);
    out
}

#[test]
fn nothing_is_drawn_for_nobody() {
    let mut out = unwatched();
    assert!(out.show().is_none());
    let mut feed = PictureFeed::new(Pacing::Lines(1)).holding(16);
    assert!(feed.redraw(&mut out, 50).is_none());
    out.frame(VideoPicture::grey(1, 1, &[1]));
    assert!(out.video().is_empty());
}

#[test]
fn a_finished_picture_goes_out_whoever_watches_and_is_shown_to_a_viewer() {
    for watched in [false, true] {
        let mut out = ChannelOutputs::default();
        out.set_video_wanted(watched);
        out.publish(image(3));
        assert!(out.video().is_empty(), "the DSP thread copies nothing");
        let mut shown = Vec::new();
        out.drain_live(|picture| shown.push(picture));
        assert_eq!(out.images(), [image(3)]);
        let expected = if watched {
            vec![image(3).picture]
        } else {
            Vec::new()
        };
        assert_eq!(shown, expected, "watched {watched}");
    }
}

#[test]
fn the_live_view_shows_the_redraws_before_the_finished_picture() {
    let mut out = ChannelOutputs::default();
    out.publish(image(2));
    if let Some(picture) = out.show() {
        picture.draw_grey(1, 1, &[1]);
    }
    let mut shown = Vec::new();
    out.drain_live(|picture| shown.push(picture.height));
    assert_eq!(shown, [1, 2]);
    assert!(out.video().is_empty());
}

/// Lines drawn by every redraw of a picture that grows a line at a time to `lines`.
fn drawn(pacing: Pacing, lines: usize) -> usize {
    let mut feed = PictureFeed::new(pacing);
    let mut out = ChannelOutputs::default();
    let mut total = 0;
    for line in 1..=lines {
        if feed.redraw(&mut out, line).is_some() {
            total += line;
        }
        out.reset();
    }
    total
}

#[test]
fn share_pacing_copies_in_proportion_to_the_picture() {
    for lines in [1, 10, 100, 1_000, 4_000, 20_000] {
        let total = drawn(Pacing::Share { min: 8, share: 16 }, lines);
        assert!(total <= 20 * lines, "{lines} lines drew {total}");
    }
}

#[test]
fn line_pacing_redraws_at_every_step() {
    assert_eq!(drawn(Pacing::Lines(16), 47), 16 + 32);
    assert_eq!(drawn(Pacing::Lines(1), 3), 1 + 2 + 3);
}

#[test]
fn spaced_pacing_waits_for_growth_and_for_time() {
    let mut feed = PictureFeed::new(Pacing::Spaced(100));
    let mut out = ChannelOutputs::default();
    assert!(feed.redraw(&mut out, Progress::at(0, 500)).is_none());
    assert!(feed.redraw(&mut out, Progress::at(1, 500)).is_some());
    assert!(feed.redraw(&mut out, Progress::at(2, 599)).is_none());
    assert!(feed.redraw(&mut out, Progress::at(2, 600)).is_some());
    assert!(feed.redraw(&mut out, Progress::at(2, 900)).is_none());
}

#[test]
fn a_viewer_who_joins_sees_the_redraw_held_back_while_unwatched() {
    let mut feed = PictureFeed::new(Pacing::Lines(16));
    let mut out = unwatched();
    assert!(feed.redraw(&mut out, 20).is_none());
    out.set_video_wanted(true);
    assert!(feed.redraw(&mut out, 21).is_some());
}

#[test]
fn a_restart_makes_the_next_redraw_due_at_once() {
    let mut feed = PictureFeed::new(Pacing::Lines(16));
    let mut out = ChannelOutputs::default();
    assert!(feed.redraw(&mut out, 16).is_some());
    assert!(feed.redraw(&mut out, 17).is_none());
    feed.restart();
    assert!(feed.redraw(&mut out, 17).is_some());
}

#[test]
fn a_redraw_lands_in_a_picture_a_viewer_let_go_of() {
    let mut feed = PictureFeed::new(Pacing::Lines(1)).holding(64);
    let mut out = ChannelOutputs::default();
    let first = feed.redraw(&mut out, 1).map(|picture| {
        picture.planes(4, 4).0.fill(9);
        picture.luma.as_ptr()
    });
    let taken: Vec<_> = out.drain_video().collect();
    assert_eq!(taken[0].luma, [9; 16]);
    assert!(taken[0].luma.capacity() >= 64 && taken[0].rgb.capacity() >= 3 * 64);
    for picture in taken {
        out.recycle(picture);
    }
    let second = feed.redraw(&mut out, 2).map(|picture| {
        assert_eq!(
            (picture.width, picture.bytes()),
            (0, 0),
            "a spare comes empty"
        );
        picture.planes(8, 8);
        picture.luma.as_ptr()
    });
    assert_eq!(first, second);
}

#[test]
fn a_reset_keeps_the_live_pictures_nobody_took_as_spares() {
    let mut out = ChannelOutputs::default();
    let drawn = out.show().map(|picture| {
        picture.draw_grey(1, 1, &[5]);
        picture.luma.as_ptr()
    });
    out.reset();
    assert!(out.video().is_empty());
    assert_eq!(out.show().map(|picture| picture.luma.as_ptr()), drawn);
}

#[test]
fn a_hand_over_keeps_the_spares_with_the_channel() {
    let mut channel = ChannelOutputs::default();
    channel.recycle(VideoPicture::grey(1, 1, &[1]));
    channel.publish(image(1));
    let mut next = ChannelOutputs::default();
    next.recycle(VideoPicture::grey(1, 1, &[2]));
    channel.hand_over(&mut next);
    assert_eq!(next.images().len(), 1, "the block went out");
    assert!(channel.images().is_empty());
    let mut kept = Vec::new();
    while let Some(picture) = channel.pictures.spares.pop() {
        kept.push(picture.luma[0]);
    }
    kept.sort_unstable();
    assert_eq!(kept, [1, 2]);
    assert!(next.pictures.spares.is_empty());
}

#[test]
fn spares_stay_few() {
    let mut out = ChannelOutputs::default();
    for _ in 0..3 * SPARES {
        out.recycle(VideoPicture::default());
    }
    assert_eq!(out.pictures.spares.len(), SPARES);
}

#[test]
fn a_grey_picture_carries_its_level_in_every_colour() {
    let picture = VideoPicture::grey(2, 1, &[3, 4]);
    assert_eq!(picture.rgb, [3, 3, 3, 4, 4, 4]);
    let mut drawn = VideoPicture::default();
    drawn.planes(2, 1).1[1] = [1, 2, 3];
    assert_eq!((drawn.luma.len(), drawn.rgb), (2, vec![0, 0, 0, 1, 2, 3]));
}
