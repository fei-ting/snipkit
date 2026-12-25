//! 单次截图的标注对象、编辑事务与撤销。所有坐标相对冻结桌面左上角，单位为物理像素。
use crate::selection::Area;
use std::{collections::VecDeque, rc::Rc};
mod geometry;
pub(crate) mod render;
#[cfg(test)]
mod tests;
pub(crate) mod text;

pub(crate) type Pt = (i32, i32);
pub(crate) const COLORS: [u32; 8] = [
    0xff3b30, 0xff9500, 0xffcc00, 0x34c759, 0x007aff, 0xaf52de, 0, 0xffffff,
];

/// 顺序与工具栏一致，各工具的会话属性相互独立。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tool {
    Rectangle,
    Oval,
    Arrow,
    Pen,
    Text,
    Mosaic,
}
use Tool::*;
pub(crate) const TOOLS: [Tool; 6] = [Rectangle, Oval, Arrow, Pen, Text, Mosaic];
impl Tool {
    /// 粗细及直径为物理像素，字号为 pt。
    pub(crate) fn sizes(self) -> &'static [i32] {
        match self {
            Pen => &[2, 4, 6, 8, 12],
            Text => &[12, 14, 16, 18, 24, 32, 48],
            Mosaic => &[12, 24, 36, 48],
            _ => &[2, 4, 6, 8],
        }
    }
    /// 连续工具在每次落笔后保持激活，直至用户主动退出。
    pub(crate) fn continuous(self) -> bool {
        matches!(self, Pen | Mosaic)
    }
}

/// 颜色为 0xRRGGBB。文字大小以 pt 计，其他工具以物理像素计。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Style {
    pub color: u32,
    pub size: i32,
    pub bold: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Property {
    Color(u32),
    Size(i32),
    Bold(bool),
}
impl Property {
    fn apply(self, s: &mut Style) -> usize {
        match self {
            Self::Color(c) => {
                s.color = c;
                0
            }
            Self::Size(w) => {
                s.size = w;
                1
            }
            Self::Bold(b) => {
                s.bold = b;
                2
            }
        }
    }
}

/// 框以对角点记录，箭头按尾、尖记录，笔迹分段保存相对起点的偏移，移动时共享轨迹。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Mark {
    pub tool: Tool,
    pub style: Style,
    pub a: Pt,
    pub b: Pt,
    paths: Rc<Vec<Vec<Pt>>>,
    mosaic: Option<Rc<MosaicCache>>,
    pub content: String,
    // 自动增高时记录锁定选区的下边界，手动定高后为 None。选区改变时旧历史已清空。
    auto_grow_to: Option<i32>,
}
impl Mark {
    fn new(tool: Tool, style: Style, a: Pt) -> Self {
        Self {
            tool,
            style,
            a,
            b: a,
            paths: Rc::new(if tool.continuous() {
                vec![vec![(0, 0)]]
            } else {
                vec![]
            }),
            mosaic: (tool == Mosaic).then(|| Rc::new(MosaicCache::new((0, 0)))),
            content: String::new(),
            auto_grow_to: None,
        }
    }
}

/// 选中或正在输入时，边框负责移动，控制点负责调整大小。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Control {
    Border,
    Handle(usize),
}
impl Control {
    pub(crate) fn handle(self) -> Option<usize> {
        match self {
            Self::Border => None,
            Self::Handle(id) => Some(id),
        }
    }
}

/// 草稿独立于已提交对象，编辑旧对象时在原位置替换预览。
pub(crate) struct Draft {
    pub mark: Mark,
    index: Option<usize>,
    touched: [Option<Property>; 3],
    pub caret: usize,
}
/// 仅保存拖动前的几何状态，原文、插入点和未提交的样式始终留在草稿内。
struct TextDrag {
    editing: bool,
    frame: Area,
    auto_grow_to: Option<i32>,
    minimum: Pt,
}
struct Gesture {
    text: Option<TextDrag>,
    start: Pt,
    last: Pt,
    tolerance: Pt,
    handle: Option<usize>,
    visible: bool,
}
enum Undo {
    Add,
    Restore(usize, Mark),
    Insert(usize, Mark),
    Clear(Vec<Mark>),
}

const MOSAIC_CHUNK_SEGMENTS: usize = 8;

/// 以相对坐标保存马赛克线段，按短段分块供局部预览查询。
#[derive(Debug, Clone, PartialEq)]
struct MosaicChunk {
    segments: Vec<(Pt, Pt)>,
    bounds: Option<Area>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct MosaicCache {
    chunks: Vec<MosaicChunk>,
    bounds: Option<Area>,
}

impl MosaicCache {
    fn new(point: Pt) -> Self {
        let mut cache = Self::default();
        cache.push(point, point);
        cache
    }

    fn include(bounds: &mut Option<Area>, a: Pt, b: Pt) {
        let line = Area {
            l: a.0.min(b.0),
            t: a.1.min(b.1),
            r: a.0.max(b.0),
            b: a.1.max(b.1),
        };
        *bounds = Some(bounds.map_or(line, |old| Area {
            l: old.l.min(line.l),
            t: old.t.min(line.t),
            r: old.r.max(line.r),
            b: old.b.max(line.b),
        }));
    }

    fn push(&mut self, a: Pt, b: Pt) {
        if self
            .chunks
            .last()
            .is_none_or(|chunk| chunk.segments.len() == MOSAIC_CHUNK_SEGMENTS)
        {
            self.chunks.push(MosaicChunk {
                segments: Vec::with_capacity(MOSAIC_CHUNK_SEGMENTS),
                bounds: None,
            });
        }
        let chunk = self.chunks.last_mut().expect("chunk was just created");
        chunk.segments.push((a, b));
        Self::include(&mut chunk.bounds, a, b);
        Self::include(&mut self.bounds, a, b);
    }

    /// 活跃路径最后的线段会随新采样点替换，块内边界最多重算八条线段。
    fn pop_last(&mut self) {
        let Some(chunk) = self.chunks.last_mut() else {
            return;
        };
        chunk.segments.pop();
        if chunk.segments.is_empty() {
            self.chunks.pop();
            return;
        }
        chunk.bounds = None;
        for &(a, b) in &chunk.segments {
            Self::include(&mut chunk.bounds, a, b);
        }
    }

    #[cfg(test)]
    fn segments_intersecting(&self, origin: Pt, size: i32, tile: Area) -> usize {
        let pad = size / 2 + 1;
        self.chunks
            .iter()
            .filter(|chunk| {
                let Some(bounds) = chunk.bounds else {
                    return false;
                };
                Area::at(
                    origin.0 + bounds.l - pad,
                    origin.1 + bounds.t - pad,
                    bounds.w() + pad * 2,
                    bounds.h() + pad * 2,
                )
                .intersect(tile)
                .valid()
            })
            .map(|chunk| chunk.segments.len())
            .sum()
    }
}

/// 每次有效编辑只存被改变的对象，不复制冻结画面。
pub(crate) struct Editor {
    items: Vec<Mark>,
    history: VecDeque<Undo>,
    defaults: [Style; 6],
    pub active: Option<Tool>,
    pub selected: Option<usize>,
    pub draft: Option<Draft>,
    gesture: Option<Gesture>,
}
impl Default for Editor {
    fn default() -> Self {
        Self {
            items: vec![],
            history: VecDeque::new(),
            defaults: TOOLS.map(|tool| Style {
                size: match tool {
                    Pen => 4,
                    Text => 16,
                    Mosaic => 24,
                    _ => 6,
                },
                color: COLORS[0],
                bold: false,
            }),
            active: None,
            selected: None,
            draft: None,
            gesture: None,
        }
    }
}
impl Editor {
    /// 是否因存在已提交标注而锁定选区。
    pub(crate) fn locked(&self) -> bool {
        !self.items.is_empty()
    }
    /// 是否存在可恢复的已提交操作。
    pub(crate) fn can_undo(&self) -> bool {
        !self.history.is_empty()
    }
    /// 是否正在绘制或调整对象，包括尚未越过拖动容差的阶段。
    pub(crate) fn dragging(&self) -> bool {
        self.gesture.is_some()
    }
    /// 编辑中的拖动保留输入法关联。仅选中对象时的拖动不会启动输入法。
    pub(crate) fn typing(&self) -> bool {
        self.draft.is_some()
            && self
                .gesture
                .as_ref()
                .is_none_or(|g| g.text.as_ref().is_some_and(|t| t.editing))
    }
    /// 仅在空画布的截图范围确实改变后调用，保留会话工具属性。
    pub(crate) fn range_changed(&mut self) {
        self.history.clear();
    }
    /// 合成时沿用原叠放次序，替换被编辑对象，最后才追加新建草稿。
    pub(crate) fn visible(&self) -> impl Iterator<Item = &Mark> {
        let draft = self
            .draft
            .as_ref()
            .filter(|_| self.gesture.as_ref().is_none_or(|g| g.visible));
        self.items
            .iter()
            .enumerate()
            .map(move |(i, m)| draft.filter(|d| d.index == Some(i)).map_or(m, |d| &d.mark))
            .chain(draft.filter(|d| d.index.is_none()).map(|d| &d.mark))
    }
    /// 优先返回正在预览的草稿，否则返回选中的已提交对象。
    pub(crate) fn current(&self) -> Option<&Mark> {
        self.draft
            .as_ref()
            .map(|d| &d.mark)
            .or_else(|| self.items.get(self.selected?))
    }
    /// 属性面板优先显示对象自身状态，其次是当前工具的默认值。
    pub(crate) fn panel(&self) -> Option<(Tool, Style)> {
        if let Some(m) = self.current() {
            Some((m.tool, m.style))
        } else {
            let t = self.active?;
            Some((t, self.defaults[t as usize]))
        }
    }
    fn record(&mut self, u: Undo) {
        if self.history.len() == 20 {
            self.history.pop_front();
        }
        self.history.push_back(u);
    }
    fn put(&mut self, index: Option<usize>, m: Mark) {
        let continuous = m.tool.continuous() && index.is_none();
        if let Some(i) = index {
            if self.items[i] == m {
                return;
            }
            let old = std::mem::replace(&mut self.items[i], m);
            self.record(Undo::Restore(i, old));
        } else {
            self.items.push(m);
            self.record(Undo::Add);
        }
        if !continuous {
            self.selected = index.or(Some(self.items.len() - 1));
            self.active = None;
        }
    }
    /// 回退最近一次有效操作。草稿未结束前不允许改变对象索引。
    pub(crate) fn undo(&mut self) {
        if self.draft.is_some() {
            return;
        }
        let Some(u) = self.history.pop_back() else {
            return;
        };
        self.selected = None;
        match u {
            Undo::Add => {
                self.items.pop();
            }
            Undo::Restore(i, m) => self.items[i] = m,
            Undo::Insert(i, m) => self.items.insert(i, m),
            Undo::Clear(v) => self.items = v,
        }
    }
    /// 移除选中对象，同时保留原叠放位置供撤销。
    pub(crate) fn delete(&mut self) {
        if self.draft.is_some() {
            return;
        }
        if let Some(i) = self.selected.take() {
            let m = self.items.remove(i);
            self.record(Undo::Insert(i, m));
        }
    }
    /// 将全部对象作为一个撤销步骤移出画布，调用前应先结束草稿。
    pub(crate) fn clear(&mut self) {
        if !self.locked() {
            return;
        }
        self.selected = None;
        let old = std::mem::take(&mut self.items);
        self.record(Undo::Clear(old));
    }
    /// 编辑文字时延迟写入默认值。仅选择旧对象不会更改下一笔属性。
    pub(crate) fn change(&mut self, property: Property) {
        if let Some(d) = self.draft.as_mut() {
            let i = property.apply(&mut d.mark.style);
            d.touched[i] = Some(property);
            d.mark.grow_text();
        } else if let Some((tool, _)) = self.panel() {
            property.apply(&mut self.defaults[tool as usize]);
            if let Some(i) = self.selected {
                let mut m = self.items[i].clone();
                property.apply(&mut m.style);
                m.grow_text();
                self.put(Some(i), m);
            }
        }
    }
    fn edit(&mut self, p: Pt, index: Option<usize>) {
        let mark = if let Some(i) = index {
            self.items[i].clone()
        } else {
            let Some(t) = self.active else { return };
            Mark::new(t, self.defaults[t as usize], p)
        };
        self.selected = index;
        self.draft = Some(Draft {
            index,
            touched: [None; 3],
            caret: mark.content.len(),
            mark,
        });
    }
    /// 创建空白输入区，或用命中的原对象开启一次文字修改。
    pub(crate) fn start_text(&mut self, p: Pt, index: Option<usize>, area: Area) {
        if !area.valid() {
            return;
        }
        self.active = Some(Text);
        self.edit(p, index);
        self.active = None;
        if let Some(d) = &mut self.draft {
            if index.is_none() {
                let (w, h) = (200.min(area.w()), 80.min(area.h()));
                let x = p.0.clamp(area.l, area.r - w);
                let y = p.1.clamp(area.t, area.b - h);
                d.mark.a = (x, y);
                d.mark.b = (x + w, y + h);
                d.mark.auto_grow_to = Some(area.b);
            } else if let Some(offset) = text::caret_at(&d.mark, p) {
                d.caret = offset;
            }
        }
    }
    /// 光标用 UTF-8 字节偏移表示，所有移动均保持在字符边界。
    pub(crate) fn insert(&mut self, s: &str) {
        if let Some(d) = self.draft.as_mut() {
            d.mark.content.insert_str(d.caret, s);
            d.caret += s.len();
            d.mark.grow_text();
        }
    }
    /// 按 Unicode 字符移动插入点，向左时可同时删除前一个字符。
    pub(crate) fn navigate(&mut self, right: bool, erase: bool) {
        if let Some(d) = self.draft.as_mut() {
            let s = &mut d.mark.content;
            if right {
                d.caret += s[d.caret..].chars().next().map_or(0, char::len_utf8);
            } else if let Some((i, _)) = s[..d.caret].char_indices().next_back() {
                if erase {
                    s.replace_range(i..d.caret, "");
                }
                d.caret = i;
            }
        }
    }
    /// 提交或放弃当前文字，纯空白和未改变的内容不会改动对象和默认值。
    pub(crate) fn end_text(&mut self, commit: bool) {
        if !self.typing() || self.dragging() {
            return;
        }
        let Some(d) = self.draft.take() else { return };
        if !commit
            || d.mark.content.trim().is_empty()
            || d.index.is_some_and(|i| self.items[i] == d.mark)
        {
            return;
        }
        for p in d.touched.into_iter().flatten() {
            p.apply(&mut self.defaults[Text as usize]);
        }
        self.put(d.index, d.mark);
    }
    /// 按激活工具开始新笔，容差取按下点所在显示器的物理像素值。
    pub(crate) fn begin(&mut self, p: Pt, tolerance: Pt) {
        self.edit(p, None);
        self.gesture = Some(Gesture {
            start: p,
            last: p,
            tolerance,
            text: None,
            handle: None,
            visible: self.active.is_some_and(Tool::continuous),
        });
    }
    /// 开始调整命中对象，未命中控制点时移动整个对象。
    pub(crate) fn adjust(&mut self, p: Pt, i: usize, handle: Option<usize>) {
        self.edit(p, Some(i));
        self.start_adjustment(p, handle, false);
    }
    /// 调整正在输入的文本框，不另建或提前提交草稿。
    pub(crate) fn adjust_draft(&mut self, p: Pt, handle: Option<usize>) {
        self.start_adjustment(p, handle, true);
    }
    fn start_adjustment(&mut self, p: Pt, handle: Option<usize>, editing: bool) {
        let Some(d) = &self.draft else { return };
        let m = &d.mark;
        let text = (m.tool == Text).then(|| TextDrag {
            editing,
            frame: m.bounds(),
            auto_grow_to: m.auto_grow_to,
            minimum: text::metrics(m.style).unwrap_or((1, 1)),
        });
        self.gesture = Some(Gesture {
            text,
            start: p,
            last: p,
            tolerance: (0, 0),
            handle,
            visible: true,
        });
    }
    /// 预览时不写历史。框和箭头一旦越过起点容差便不再退回单击状态。
    pub(crate) fn track(&mut self, p: Pt, area: Area) -> Area {
        let (Some(g), Some(d)) = (&mut self.gesture, &mut self.draft) else {
            return Area::default();
        };
        let m = &mut d.mark;
        let mut dirty = Area::default();
        if d.index.is_some() || g.text.is_some() {
            if let Some(id) = g.handle {
                let delta = (p.0 - g.start.0, p.1 - g.start.1);
                if let Some(t) = &g.text {
                    m.resize_text(t, id, delta, area);
                } else if let Some(i) = d.index {
                    m.resize(&self.items[i], id, delta, area);
                }
            } else if p != g.last {
                m.translate((p.0 - g.last.0, p.1 - g.last.1), area);
            }
        } else if m.tool.continuous() {
            let changed = m.extend(g.last, p, area);
            if m.tool == Mosaic {
                dirty = changed;
            }
        } else {
            g.visible |=
                (p.0 - g.start.0).abs() > g.tolerance.0 || (p.1 - g.start.1).abs() > g.tolerance.1;
            m.b = m.clamp_endpoint(p, area);
        }
        g.last = p;
        dirty
    }

    /// 新建中的马赛克按当前线段局部重绘。移动已有对象仍重绘新旧完整边界。
    pub(crate) fn drawing_mosaic(&self) -> bool {
        self.gesture.as_ref().is_some_and(|g| g.text.is_none())
            && self
                .draft
                .as_ref()
                .is_some_and(|d| d.index.is_none() && d.mark.tool == Mosaic)
    }
    /// 整笔移入屏幕间隙时舍弃预览，避免丢失可见马赛克。
    pub(crate) fn finish(&mut self, covered: impl FnOnce(&Mark) -> bool) {
        let Some(g) = self.gesture.take() else { return };
        if let (Some(t), Some(d)) = (&g.text, &mut self.draft) {
            // 整框上移后才补足先前被选区底边截断的高度，避免移动中框体跳动。
            if g.handle.is_none() && d.mark.a.1 < t.frame.t {
                d.mark.grow_text();
            }
            if t.editing {
                return;
            }
        }
        let Some(d) = self.draft.take() else { return };
        if g.visible && d.mark.valid() && (d.mark.tool != Mosaic || covered(&d.mark)) {
            self.put(d.index, d.mark);
        }
    }
    /// 只退出当前一层，返回是否消费了本次取消。
    pub(crate) fn dismiss(&mut self) -> bool {
        if let Some(t) = self
            .gesture
            .take()
            .and_then(|g| g.text)
            .filter(|t| t.editing)
        {
            if let Some(d) = &mut self.draft {
                d.mark.a = (t.frame.l, t.frame.t);
                d.mark.b = (t.frame.r, t.frame.b);
                d.mark.auto_grow_to = t.auto_grow_to;
            }
            return true;
        }
        if self.draft.take().is_some() {
            return true;
        }
        self.active.take().is_some() || self.selected.take().is_some()
    }
}
