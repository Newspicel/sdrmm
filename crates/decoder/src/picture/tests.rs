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

/// Lines drawn by every redraw of a picture that grows a line at a time to `lines`, each line
/// settled once drawn, as its viewer hands every picture back.
fn extended(pacing: Pacing, lines: usize) -> usize {
    let mut feed = PictureFeed::new(pacing);
    let mut out = ChannelOutputs::default();
    let mut total = 0;
    for line in 1..=lines {
        if let Some(redraw) = feed.extend(&mut out, line, line) {
            let drawn = redraw.picture.lines_from(2, line as u16, redraw.from);
            total += line - drawn.first;
        }
        out.reset();
    }
    total
}

#[test]
fn a_settled_picture_is_drawn_once_however_often_it_redraws() {
    assert_eq!(extended(Pacing::Lines(1), 6_000), 6_000);
    assert_eq!(extended(Pacing::Lines(16), 6_008), 6_000);
    assert_eq!(drawn(Pacing::Lines(16), 6_000), 1_128_000);
}

fn grow(feed: &mut PictureFeed, out: &mut ChannelOutputs, lines: u16, settled: usize) -> usize {
    let redraw = feed.extend(out, usize::from(lines), settled).expect("due");
    let drawn = redraw.picture.lines_from(1, lines, redraw.from);
    drawn.luma.fill(lines as u8);
    drawn.first
}

#[test]
fn a_redraw_draws_from_the_lines_the_picture_carries_settled() {
    let mut feed = PictureFeed::new(Pacing::Lines(1));
    let mut out = ChannelOutputs::default();
    assert_eq!(grow(&mut feed, &mut out, 2, 1), 0);
    out.reset();
    assert_eq!(
        grow(&mut feed, &mut out, 3, 3),
        1,
        "the open line is redrawn"
    );
    assert_eq!(out.video()[0].luma, [2, 3, 3]);
    out.reset();
    assert_eq!(grow(&mut feed, &mut out, 5, 5), 3);
    assert_eq!(out.video()[0].luma, [2, 3, 3, 5, 5]);
}

#[test]
fn the_spare_that_carries_the_most_is_redrawn() {
    let mut feed = PictureFeed::new(Pacing::Lines(1));
    let mut out = ChannelOutputs::default();
    grow(&mut feed, &mut out, 1, 1);
    grow(&mut feed, &mut out, 2, 2);
    grow(&mut feed, &mut out, 4, 4);
    out.recycle(VideoPicture::grey(1, 9, &[7; 9]));
    out.reset();
    assert_eq!(grow(&mut feed, &mut out, 6, 6), 4);
    assert_eq!(grow(&mut feed, &mut out, 7, 7), 2);
    assert_eq!(grow(&mut feed, &mut out, 8, 8), 1);
    assert_eq!(grow(&mut feed, &mut out, 9, 9), 0, "another's picture");
}

#[test]
fn a_restart_draws_the_picture_whole() {
    let mut feed = PictureFeed::new(Pacing::Lines(1));
    let mut out = ChannelOutputs::default();
    grow(&mut feed, &mut out, 4, 4);
    out.reset();
    feed.restart();
    assert_eq!(grow(&mut feed, &mut out, 5, 5), 0);
    out.reset();
    assert_eq!(grow(&mut feed, &mut out, 6, 6), 5);
}

#[test]
fn a_line_rewritten_below_the_settled_ones_restarts_the_picture() {
    let mut feed = PictureFeed::new(Pacing::Lines(1));
    let mut out = ChannelOutputs::default();
    grow(&mut feed, &mut out, 4, 3);
    out.reset();
    feed.rewrote(3);
    assert_eq!(
        grow(&mut feed, &mut out, 5, 3),
        3,
        "an open line may change"
    );
    out.reset();
    feed.rewrote(2);
    assert_eq!(grow(&mut feed, &mut out, 6, 3), 0);
}

#[test]
fn a_picture_carries_nothing_for_another_feed_or_once_shown_anew() {
    let mut feed = PictureFeed::new(Pacing::Lines(1));
    let mut other = PictureFeed::new(Pacing::Lines(1));
    let mut out = ChannelOutputs::default();
    grow(&mut feed, &mut out, 4, 4);
    out.reset();
    assert_eq!(grow(&mut other, &mut out, 4, 4), 0);
    out.reset();
    assert_eq!(grow(&mut feed, &mut out, 5, 5), 0);
    out.reset();
    assert_eq!(out.show().map(|picture| picture.bytes()), Some(0));
    out.reset();
    assert_eq!(grow(&mut feed, &mut out, 6, 6), 0);
}

#[test]
fn lines_are_kept_only_at_the_same_width() {
    let mut picture = VideoPicture::grey(2, 2, &[1, 2, 3, 4]);
    let lines = picture.lines_from(2, 3, 5);
    assert_eq!((lines.first, lines.luma.len(), lines.rgb.len()), (2, 2, 2));
    assert_eq!(picture.luma, [1, 2, 3, 4, 0, 0]);
    assert_eq!(picture.rgb[6..], [3, 3, 3, 4, 4, 4, 0, 0, 0, 0, 0, 0]);
    assert_eq!(picture.lines_from(3, 2, 1).first, 0);
    assert_eq!((picture.luma.len(), picture.rgb.len()), (6, 18));
    assert!(
        picture
            .luma
            .iter()
            .chain(&picture.rgb)
            .all(|&level| level == 0)
    );
}

#[test]
fn pictures_that_show_the_same_are_equal_whatever_drew_them() {
    let mut feed = PictureFeed::new(Pacing::Lines(1));
    let mut out = ChannelOutputs::default();
    grow(&mut feed, &mut out, 2, 2);
    assert_eq!(
        out.video()[0],
        VideoPicture::new(1, 2, vec![2, 2], vec![0; 6])
    );
}

#[test]
fn a_look_is_held_until_due_and_restarts_the_feed_where_it_changed() {
    let mut feed = PictureFeed::new(Pacing::Lines(4));
    let mut look = Look::new(Pacing::Share { min: 8, share: 4 });
    let mut out = ChannelOutputs::default();
    assert_eq!(look.at(0, &mut feed, || 'a'), 'a');
    assert_eq!(grow(&mut feed, &mut out, 4, 4), 0);
    out.reset();
    assert_eq!(look.at(7, &mut feed, || 'b'), 'a', "not due");
    assert_eq!(look.at(8, &mut feed, || 'a'), 'a', "taken, the same");
    assert_eq!(grow(&mut feed, &mut out, 8, 8), 4);
    out.reset();
    assert_eq!(look.at(15, &mut feed, || 'b'), 'a', "not due");
    assert_eq!(look.at(16, &mut feed, || 'b'), 'b');
    assert_eq!(look.held(), Some('b'));
    assert_eq!(grow(&mut feed, &mut out, 16, 16), 0, "drawn whole anew");
    out.reset();
    assert_eq!(look.at(40, &mut feed, || 'b'), 'b');
    assert_eq!(look.at(50, &mut feed, || 'c'), 'b', "a fourth of 50 is 12");
    assert_eq!(look.at(53, &mut feed, || 'c'), 'c');
    look.restart();
    assert_eq!(look.at(53, &mut feed, || 'd'), 'd');
}
