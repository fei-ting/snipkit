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
    e.start_text((24, 24), None);
    e.insert(" \t　\n");
    e.change(Property::Size(48));
    e.end_text(true);
    assert!(!e.can_undo());
    e.start_text((24, 24), None);
    e.insert("  一\n 二 ");
    e.end_text(true);
    assert_eq!(e.items[0].style.size, 16);
    e.start_text((0, 0), Some(0));
    e.change(Property::Bold(true));
    e.change(Property::Color(1));
    e.end_text(true);
    e.undo();
    assert!(!e.items[0].style.bold);
    assert_eq!(e.items[0].content, "  一\n 二 ");
    e.start_text((0, 0), Some(0));
    e.change(Property::Size(32));
    e.draft.as_mut().unwrap().mark.content.clear();
    e.end_text(true);
    assert_eq!(e.items[0].style.size, 16);
    e.start_text((60, 60), None);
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
    assert_eq!(e.items[0].bounds(canvas()), Area::at(20, 20, 20, 20));
}

#[test]
fn resize_move_reverse_cancel_and_delete() {
    let mut e = Editor::default();
    draw(&mut e, Oval, (100, 100), (40, 40));
    e.adjust((40, 40), 0, Some(0));
    e.track((150, 99), canvas());
    e.finish(|_| true);
    assert_eq!(e.items[0].bounds(canvas()), Area::at(80, 80, 20, 20));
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
        assert_eq!(e.items[0].a, (276, 200));
        e.undo();
        assert_eq!(e.items[0].a, (0, 0));
    }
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
        e.start_text((15, 30), None);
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
    e.start_text((0, 0), None);
    let original = "  一二三\n四 \t";
    e.insert(original);
    e.insert("🙂");
    e.navigate(false, true);
    e.end_text(true);
    let mark = &e.items[0];
    let l = text::layout(mark, canvas(), None).unwrap();
    assert_eq!(l.bounds.h(), 2 * l.height);
    assert!(
        text::layout(mark, Area::at(0, 0, 25, 200), None)
            .unwrap()
            .bounds
            .h()
            > l.bounds.h()
    );
    let mut output = vec![0; 60000];
    render::compose(&e, &[], canvas(), canvas(), &mut output).unwrap();
    assert!(output.iter().any(|&px| px != 0));
    e.adjust((0, 0), 0, None);
    e.track((600, 400), canvas());
    e.finish(|_| true);
    assert_eq!(e.items[0].content, original);
    assert_eq!(e.items[0].a.1, 200 - l.height);
    e.undo();
    assert_eq!(e.items[0].content, original);
    e.undo();
    assert!(!e.locked());
}
