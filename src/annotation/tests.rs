use super::*;
use Tool::*;

fn canvas() -> Area {
    Area::at(0, 0, 300, 200)
}
fn draw(e: &mut Editor, t: Tool, a: Pt, b: Pt) {
    e.active = Some(t);
    e.begin(a, (4, 4));
    e.track(b, canvas());
    e.finish(|_| true);
}

#[test]
fn creation_threshold_and_clipping() {
    for t in [Rectangle, Oval, Arrow] {
        let mut e = Editor::default();
        for end in [(104, 104), (119, 100), (100, 119), (117, 116)] {
            draw(&mut e, t, (100, 100), end);
            assert!(e.items.is_empty() && !e.can_undo());
            assert_eq!(e.active, Some(t));
        }
        draw(&mut e, t, (290, 190), (400, 400));
        assert!(e.items.is_empty());
        draw(
            &mut e,
            t,
            (100, 100),
            if t == Arrow { (83, 83) } else { (80, 80) },
        );
        assert_eq!(e.selected, Some(0));
        assert_eq!(e.active, None);
    }
}
#[test]
fn history_cap_clear_and_defaults() {
    let mut e = Editor::default();
    for _ in 0..21 {
        draw(&mut e, Pen, (20, 20), (20, 20));
    }
    assert_eq!(e.active, Some(Pen));
    for _ in 0..21 {
        e.undo();
    }
    assert_eq!(e.items.len(), 1);
    e.active = None;
    e.selected = Some(0);
    e.change(Property::Color(0x007aff));
    e.clear();
    assert!(!e.locked());
    e.undo();
    assert!(e.locked());
    e.undo();
    assert_eq!(e.items[0].style.color, 0xff3b30);
    draw(&mut e, Pen, (50, 50), (50, 50));
    assert_eq!(e.items[1].style.color, 0x007aff);
    e.clear();
    e.range_changed();
    assert!(!e.can_undo());
}
#[test]
fn text_transaction_retains_original_and_remembers_only_touched_fields() {
    let mut e = Editor::default();
    e.start_text((24, 24), None, canvas());
    e.insert(" \t　\n");
    e.change(Property::Size(48));
    e.end_text(true);
    assert!(!e.can_undo());
    e.start_text((24, 24), None, canvas());
    e.insert("  一\n 二 ");
    e.end_text(true);
    assert_eq!(e.items[0].style.size, 16);
    e.start_text((0, 0), Some(0), canvas());
    e.change(Property::Bold(true));
    e.change(Property::Color(1));
    e.end_text(true);
    e.undo();
    assert!(!e.items[0].style.bold);
    assert_eq!(e.items[0].content, "  一\n 二 ");
    e.start_text((0, 0), Some(0), canvas());
    e.change(Property::Size(32));
    e.draft.as_mut().unwrap().mark.content.clear();
    e.end_text(true);
    assert_eq!(e.items[0].style.size, 16);
    e.start_text((60, 60), None, canvas());
    let style = e.draft.as_ref().unwrap().mark.style;
    assert!(style.bold && style.color == 1 && style.size == 16);
}
#[test]
fn handle_priority_and_border_hit() {
    for t in [Rectangle, Oval] {
        let mut e = Editor::default();
        draw(&mut e, t, (20, 20), (40, 40));
        for (dx, id) in [(4, 0), (5, 0), (6, 4)] {
            assert_eq!(e.hit((20 + dx, 20), canvas(), |_| 20), Some((0, Some(id))));
        }
        e.change(Property::Size(8));
        e.selected = None;
        for x in 29..=31 {
            assert!(e.hit((x, 30), canvas(), |_| 20).is_none());
        }
    }
    let mut e = Editor::default();
    draw(&mut e, Rectangle, (50, 50), (150, 150));
    e.change(Property::Size(2));
    e.selected = None;
    for y in 46..=48 {
        assert_eq!(e.hit((100, y), canvas(), |_| 10).is_some(), y >= 47);
    }
}

#[test]
fn drag_tolerance_is_latched_before_clamping() {
    let mut e = Editor {
        active: Some(Rectangle),
        ..Default::default()
    };
    e.begin((20, 20), (24, 30));
    e.track((44, 50), canvas());
    assert_eq!(e.visible().count(), 0);
    e.track((45, 20), canvas());
    e.track((40, 40), canvas());
    assert_eq!(e.visible().count(), 1);
    e.finish(|_| true);
    assert_eq!(e.items[0].bounds(), Area::at(20, 20, 20, 20));
}

#[test]
fn resize_move_reverse_cancel_and_delete() {
    let mut e = Editor::default();
    draw(&mut e, Oval, (100, 100), (40, 40));
    e.adjust((40, 40), 0, Some(0));
    e.track((150, 99), canvas());
    e.finish(|_| true);
    assert_eq!(e.items[0].bounds(), Area::at(80, 80, 20, 20));
    e.adjust((80, 80), 0, None);
    e.track((500, 120), canvas());
    e.track((520, 140), canvas());
    assert_eq!(e.current().unwrap().a, (280, 140));
    e.track((519, 139), canvas());
    assert_eq!(e.current().unwrap().a, (279, 139));
    assert!(e.dismiss());
    assert_eq!(e.selected, Some(0));
    assert_eq!(e.items[0].a, (80, 80));
    e.delete();
    assert!(!e.locked());
    e.undo();
    e.undo();
    assert_eq!(e.items[0].a, (100, 100));
}

#[test]
fn arrow_dimensions_and_endpoints() {
    for w in [2, 4, 6, 8] {
        let mut e = Editor::default();
        draw(&mut e, Arrow, (0, 0), (100, 0));
        e.change(Property::Size(w));
        let a = e.items[0].arrow();
        assert_eq!(
            (a[0].1 - a[6].1, a[1].1 - a[5].1, a[2].1 - a[4].1),
            (w as f64 * 0.5, w as f64, w as f64 * 2.5)
        );
        assert_eq!(a[2].0, (100 - 3 * w) as f64);
        e.adjust((100, 0), 0, Some(1));
        e.track((10, 0), canvas());
        e.finish(|_| true);
        assert_eq!(e.items[0].b, (24, 0));
        if w == 8 {
            assert_eq!(e.items[0].arrow()[1], (12., 4.));
        }
        e.adjust((0, 0), 0, None);
        e.track((500, 500), canvas());
        e.finish(|_| true);
        assert_eq!(e.items[0].a, (275, 199));
        assert_eq!(e.items[0].b, (299, 199));
        e.undo();
        assert_eq!(e.items[0].a, (0, 0));
    }
}

#[test]
fn arrow_endpoints_stay_inside_half_open_selection() {
    let area = Area::at(10, 20, 100, 80);
    let make_arrow = |a, b| {
        let mut e = Editor {
            active: Some(Arrow),
            ..Default::default()
        };
        e.begin(a, (4, 4));
        e.track(b, area);
        e.finish(|_| true);
        e
    };
    let last_pixel = (area.r - 1, area.b - 1);

    let e = make_arrow((30, 40), (area.r + 100, area.b + 100));
    assert_eq!(e.items[0].b, last_pixel);

    let mut e = make_arrow((30, 40), (80, 60));
    for (handle, point) in [(0, (30, 40)), (1, (80, 60))] {
        e.adjust(point, 0, Some(handle));
        e.track((area.r, area.b), area);
        assert_eq!(e.current().unwrap().handles()[handle], last_pixel);
        e.finish(|_| true);
        assert_eq!(e.items[0].handles()[handle], last_pixel);
        assert_eq!(e.hit(last_pixel, area, |_| 10), Some((0, Some(handle))));
        e.undo();
    }

    e.adjust((50, 50), 0, None);
    e.track((area.r + 100, area.b + 100), area);
    e.finish(|_| true);
    assert_eq!(e.items[0].a, (59, 79));
    assert_eq!(e.items[0].b, last_pixel);
}

#[test]
fn arrow_minimum_length_uses_only_pixels_inside_selection() {
    let mut e = Editor::default();
    // 选区最右列为 299，从 276 向右最多只能画出 23 px。
    draw(&mut e, Arrow, (276, 50), (300, 50));
    assert!(!e.locked() && !e.can_undo());
    assert_eq!(e.active, Some(Arrow));
    draw(&mut e, Arrow, (275, 50), (300, 50));
    assert_eq!(e.items[0].b, (299, 50));

    // 已有箭头调到最小长度时，若沿拖动方向仍放不下，保留上一个有效端点。
    draw(&mut e, Arrow, (276, 50), (276, 100));
    e.adjust((276, 100), 1, Some(1));
    e.track((290, 50), canvas());
    e.finish(|_| true);
    assert_eq!(e.items[1].b, (276, 100));
    e.undo();
    assert_eq!(e.items.len(), 1);
}

#[test]
fn interrupted_pen_stays_one_object_and_overlap_uses_z_order() {
    let mut e = Editor {
        active: Some(Pen),
        ..Default::default()
    };
    e.change(Property::Size(2));
    e.begin((10, 10), (4, 4));
    for p in [(100, -20), (150, -20), (250, 10)] {
        e.track(p, canvas());
    }
    e.finish(|_| true);
    e.dismiss();
    assert_eq!(e.items.len(), 1);
    assert_eq!(e.hit((125, 0), canvas(), |_| 10), None);
    assert_eq!(e.hit((250, 10), canvas(), |_| 10), Some((0, None)));
    draw(&mut e, Pen, (0, 50), (200, 50));
    draw(&mut e, Pen, (0, 56), (200, 56));
    draw(&mut e, Mosaic, (0, 53), (200, 53));
    e.dismiss();
    assert_eq!(e.hit((100, 53), canvas(), |_| 10), Some((2, None)));
    e.adjust((100, 53), 3, None);
    e.track((150, 80), canvas());
    e.finish(|_| false);
    assert_eq!(e.items[3].a, (0, 53));
    e.undo();
    assert_eq!(e.items.len(), 3);
}

#[test]
fn long_mosaic_preview_limits_repaint_and_segment_work_to_the_tip() {
    let area = Area::at(0, 0, 1600, 100);
    let mut e = Editor {
        active: Some(Mosaic),
        ..Default::default()
    };
    e.change(Property::Size(48));
    e.begin((100, 50), (4, 4));
    let mut dirty = Area::default();
    for x in 101..=1100 {
        dirty = e.track((x, 50), area);
    }
    assert!(dirty.w() <= 64 && dirty.h() <= 64, "dirty area {dirty:?}");
    let m = e.current().unwrap();
    assert!(
        m.mosaic_segments_intersecting(Area::at(1060, 20, 80, 60)) <= 160,
        "local preview should inspect only nearby chunks"
    );
    assert_eq!(m.render_bounds().intersect(m.bounds()), m.bounds());
    let mut expected = 0;
    m.segments(|_, _| expected += 1);
    assert_eq!(m.mosaic_segments_intersecting(area), expected);
    assert!(
        expected >= 990,
        "the full output still needs the complete trail"
    );
}

#[test]
fn mosaic_chunk_cache_matches_clipped_and_reversed_paths() {
    let area = Area::at(0, 0, 220, 160);
    for size in [12, 24, 48] {
        let mut e = Editor {
            active: Some(Mosaic),
            ..Default::default()
        };
        e.change(Property::Size(size));
        e.begin((20, 25), (4, 4));
        for point in [
            (80, 28),
            (150, 43),
            (250, 50),
            (260, 60),
            (140, 80),
            (80, 110),
            (79, 110),
            (120, 60),
            (150, 40),
            (160, 40),
        ] {
            e.track(point, area);
        }
        let mark = e.current().unwrap();
        assert!(render::mosaic_stroke_matches_path(mark, area));
        for tile in [
            Area::at(0, 0, 64, 64),
            Area::at(100, 40, 70, 80),
            Area::at(150, 75, 70, 80),
        ] {
            assert!(render::mosaic_stroke_matches_path(mark, tile));
        }
    }
}

#[test]
fn mosaic_hit_testing_matches_displayed_pixel_coverage() {
    let mut e = Editor {
        active: Some(Mosaic),
        ..Default::default()
    };
    e.change(Property::Size(12));
    e.begin((0, 100), (4, 4));
    e.track((100, 0), canvas());
    e.finish(|_| true);
    e.dismiss();

    // 此像素中心到斜向笔迹的距离小于半径，整数坐标到笔迹的距离则略大于半径。
    let pixel = (50, 41);
    assert!(render::mosaic_pixel_covered(&e.items[0], pixel));
    assert_eq!(e.hit(pixel, canvas(), |_| 10), Some((0, None)));

    let outside = (50, 40);
    assert!(!render::mosaic_pixel_covered(&e.items[0], outside));
    assert_eq!(e.hit(outside, canvas(), |_| 10), None);
}

#[test]
fn inward_stroke_and_tiled_composition_agree() {
    let r = Area::at(10, 20, 100, 100);
    for tool in [Rectangle, Oval] {
        let mut e = Editor::default();
        draw(&mut e, tool, (10, 20), (110, 120));
        e.change(Property::Size(8));
        let mut full = vec![0; 10000];
        render::compose(&e, &[], r, r, &mut full).unwrap();
        for i in 0..100 {
            let inside = !(8..92).contains(&i);
            for pixel in [full[5000 + i], full[i * 100 + 50]] {
                assert_eq!(pixel != 0, inside, "{tool:?} {i}");
            }
        }
        draw(&mut e, Arrow, (20, 30), (100, 110));
        draw(&mut e, Pen, (13, 45), (70, 115));
        e.start_text((15, 30), None, r);
        e.insert("测 试A\n换行");
        e.end_text(true);
        full.fill(0);
        render::compose(&e, &[], r, r, &mut full).unwrap();
        let part = Area::at(34, 34, 44, 66);
        let mut pixels = vec![0; 44 * 66];
        render::compose(&e, &[], r, part, &mut pixels).unwrap();
        for y in 0..66 {
            assert_eq!(
                &pixels[y * 44..y * 44 + 44],
                &full[(y + 14) * 100 + 24..(y + 14) * 100 + 68]
            );
        }
    }
}

#[test]
fn text_reflows_without_losing_whitespace_or_creating_history() {
    let mut e = Editor::default();
    e.start_text((0, 0), None, canvas());
    let original = "  一二三\n四 \t";
    e.insert(original);
    e.insert("🙂");
    e.navigate(false, true);
    e.end_text(true);
    let mark = &e.items[0];
    let l = text::layout(mark, None).unwrap();
    assert_eq!(l.bounds.h(), 2 * l.height);
    // 自动折行由文本框宽度决定，调整截图范围不会参与排版。
    let mut narrow = mark.clone();
    narrow.b = (25, 200);
    assert!(text::layout(&narrow, None).unwrap().bounds.h() > l.bounds.h());
    let mut output = vec![0; 60000];
    render::compose(&e, &[], canvas(), canvas(), &mut output).unwrap();
    assert!(output.iter().any(|&px| px != 0));
    e.adjust((0, 0), 0, None);
    e.track((600, 400), canvas());
    e.finish(|_| true);
    assert_eq!(e.items[0].content, original);
    assert_eq!(e.items[0].bounds(), Area::at(100, 120, 200, 80));
    e.undo();
    assert_eq!(e.items[0].content, original);
    e.undo();
    assert!(!e.locked());
}

#[test]
fn text_box_handles_resize_independently_and_undo_restores_auto_height() {
    let mut e = Editor::default();
    e.start_text((50, 40), None, canvas());
    e.insert("中文");
    e.end_text(true);
    let before = e.items[0].clone();
    let expected = [
        (60, 55, 190, 65),
        (50, 55, 210, 65),
        (50, 40, 210, 95),
        (60, 40, 190, 95),
        (50, 55, 200, 65),
        (50, 40, 210, 80),
        (50, 40, 200, 95),
        (60, 40, 190, 80),
    ];
    for (id, (x, y, w, h)) in expected.into_iter().enumerate() {
        e.selected = Some(0);
        let p = before.handles()[id];
        assert_eq!(e.hit(p, canvas(), |_| 10), Some((0, Some(id))));
        e.adjust(p, 0, Some(id));
        e.track((p.0 + 10, p.1 + 15), canvas());
        e.finish(|_| true);
        assert_eq!(e.items[0].bounds(), Area::at(x, y, w, h));
        assert_eq!(e.items[0].auto_grow_to.is_some(), h == 80);
        assert_eq!(e.items[0].style, before.style);
        assert_eq!(e.history.len(), 2);
        e.undo();
        assert_eq!(e.items[0], before);
    }
    let (w, h) = text::metrics(before.style).unwrap();
    e.adjust((50, 40), 0, Some(0));
    e.track((900, 900), canvas());
    assert_eq!(
        e.current().unwrap().bounds(),
        Area::at(250 - w, 120 - h, w, h)
    );
    e.track((50, 40), canvas());
    e.finish(|_| true);
    assert_eq!(e.items[0], before);
    assert_eq!(e.history.len(), 1);
}

#[test]
fn text_box_small_selection_and_empty_edits_never_lock_the_canvas() {
    for (area, expected) in [
        (Area::at(50, 60, 120, 60), Area::at(50, 60, 120, 60)),
        (Area::at(20, 30, 100, 150), Area::at(20, 40, 100, 80)),
        (Area::at(25, 35, 1, 1), Area::at(25, 35, 1, 1)),
    ] {
        let mut e = Editor::default();
        e.start_text((area.l, area.t + 10.min(area.h() - 1)), None, area);
        assert_eq!(e.current().unwrap().bounds(), expected);
        e.adjust_draft((expected.r, expected.b), Some(2));
        e.track((0, 0), area);
        e.finish(|_| true);
        assert!(e.current().unwrap().bounds().valid());
        e.insert(" \t　\n");
        e.end_text(true);
        assert!(!e.locked() && !e.can_undo());
    }
}

#[test]
fn text_box_width_reflows_without_changing_the_mode_or_source() {
    let mut e = Editor::default();
    let source = "一二三四五六七八";
    e.start_text((10, 0), None, canvas());
    e.insert(source);
    let (w, h) = text::metrics(e.current().unwrap().style).unwrap();
    e.adjust_draft((210, 80), Some(2));
    e.track((10 + w, 80), canvas());
    e.finish(|_| true);
    let grown = (8 * h).min(200);
    assert_eq!(e.current().unwrap().bounds(), Area::at(10, 0, w, grown));
    assert_eq!(e.current().unwrap().auto_grow_to, Some(200));
    e.adjust_draft((10 + w, 40), Some(5));
    e.track((210, 40), canvas());
    e.finish(|_| true);
    assert_eq!(e.current().unwrap().bounds(), Area::at(10, 0, 200, grown));
    assert_eq!(e.current().unwrap().content, source);
    e.navigate(false, true);
    assert_eq!(e.current().unwrap().b.1, grown);
    e.end_text(true);
    assert_eq!(e.history.len(), 1);
}

#[test]
fn text_box_fixed_height_clips_pixels_and_undo_recovers_hidden_lines() {
    let mut e = Editor::default();
    let r = canvas();
    e.start_text((30, 10), None, r);
    let source = "文字\n二\n三\n四\n五\n六";
    e.insert(source);
    e.end_text(true);
    let original = e.items[0].clone();
    let h = text::metrics(original.style).unwrap().1;
    assert_eq!(original.bounds().h(), 6 * h);
    e.adjust((130, 10 + 6 * h), 0, Some(6));
    e.track((130, 10 + h), r);
    e.finish(|_| true);
    let fixed = e.items[0].clone();
    let l = text::layout(&fixed, Some(source.len())).unwrap();
    assert!(l.overflow && l.caret.is_none());
    assert_eq!(fixed.auto_grow_to, None);
    let mut px = vec![0; 60000];
    render::compose(&e, &[], r, r, &mut px).unwrap();
    assert!(px.iter().any(|&c| c != 0));
    assert!(px
        .iter()
        .enumerate()
        .all(|(i, &c)| c == 0 || fixed.bounds().has(i as i32 % 300, i as i32 / 300)));
    e.start_text((30, 10), Some(0), r);
    e.change(Property::Size(32));
    e.insert("额外文字\n");
    assert_eq!(e.current().unwrap().bounds(), fixed.bounds());
    e.adjust_draft((30, 10), Some(0));
    e.track((0, 0), r);
    e.finish(|_| true);
    e.draft.as_mut().unwrap().mark.content = "  \n".to_string();
    e.end_text(true);
    assert_eq!(e.items[0], fixed);
    e.undo();
    assert_eq!(e.items[0], original);
    assert!(!text::layout(&e.items[0], None).unwrap().overflow);
}

#[test]
fn text_box_with_only_clipped_rows_remains_reselectable() {
    let mut e = Editor::default();
    let area = canvas();
    e.start_text((30, 10), None, area);
    e.insert("\n甲");
    e.end_text(true);

    let auto = e.current().unwrap().clone();
    let (_, line_height) = text::metrics(auto.style).unwrap();
    assert!(auto.bounds().h() > line_height);
    assert!(!text::hit(
        &auto,
        (auto.a.0 + 10, auto.a.1 + line_height / 2)
    ));
    let bottom = auto.handles()[6];
    e.adjust(bottom, 0, Some(6));
    e.track((bottom.0, auto.a.1 + line_height), area);
    e.finish(|_| true);
    let fixed = e.current().unwrap().clone();
    assert_eq!(fixed.bounds().h(), line_height);
    assert!(text::layout(&fixed, None).unwrap().overflow);
    assert!(text::hit(
        &fixed,
        (fixed.a.0 + 10, fixed.a.1 + line_height / 2)
    ));
    assert!(!text::hit(
        &fixed,
        (fixed.bounds().r + 1, fixed.a.1 + line_height / 2)
    ));

    e.dismiss();
    let point = (
        fixed.a.0 + fixed.bounds().w() / 2,
        fixed.a.1 + line_height / 2,
    );
    assert_eq!(e.hit(point, area, |_| 10), Some((0, None)));
}

#[test]
fn text_box_moving_up_reveals_clipped_content_only_in_auto_mode() {
    let mut e = Editor::default();
    e.start_text((10, 195), None, canvas());
    e.insert("一\n二\n三\n四\n五\n六");
    e.end_text(true);
    let start = e.items[0].clone();
    assert!(text::layout(&start, None).unwrap().overflow);
    e.adjust((50, 120), 0, None);
    e.track((50, 0), canvas());
    assert_eq!(e.current().unwrap().bounds().h(), 80);
    e.finish(|_| true);
    assert!(!text::layout(&e.items[0], None).unwrap().overflow);
    assert_eq!(e.items[0].content, start.content);
    e.undo();
    assert_eq!(e.items[0], start);
    e.adjust((110, 120), 0, Some(4));
    e.track((110, 130), canvas());
    e.finish(|_| true);
    e.adjust((50, 130), 0, None);
    e.track((50, 0), canvas());
    e.finish(|_| true);
    assert_eq!(e.items[0].bounds(), Area::at(10, 0, 200, 70));
    assert!(text::layout(&e.items[0], None).unwrap().overflow);
}

#[test]
fn text_box_caret_and_hit_testing_distinguish_empty_space_from_text() {
    let mut e = Editor::default();
    draw(&mut e, Pen, (80, 50), (80, 50));
    e.dismiss();
    e.start_text((20, 20), None, canvas());
    let source = "汉字多行\n甲\n";
    e.insert(source);
    let m = e.current().unwrap();
    let h = text::metrics(m.style).unwrap().1;
    assert_eq!(text::caret_at(m, (175, 25)), Some("汉字多行".len()));
    assert_eq!(text::caret_at(m, (175, 20 + h + 2)), Some(source.len() - 1));
    assert_eq!(text::caret_at(m, (175, 95)), Some(source.len()));
    assert!(!text::hit(m, (80, 20 + h + 3)));
    assert_eq!(m.control_at((90, 20), |_| 10), Some(Control::Border));
    e.end_text(true);
    assert_eq!(e.hit((80, 50), canvas(), |_| 10), Some((0, None)));
    assert_eq!(e.hit((25, 25), canvas(), |_| 10), Some((1, None)));
    assert_eq!(e.hit((175, 95), canvas(), |_| 10), None);
    e.start_text((20, 20), Some(1), canvas());
    e.insert("🙂\t");
    let m = e.current().unwrap();
    for x in 20..220 {
        let offset = text::caret_at(m, (x, 25)).unwrap();
        assert!(m.content.is_char_boundary(offset));
    }
}
