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
    pub content: String,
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
            content: String::new(),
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
struct Gesture {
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
    /// 文字草稿存在且不属于鼠标移动手势时，输入只作用于文字。
    pub(crate) fn typing(&self) -> bool {
        self.draft.is_some() && !self.dragging()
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
        } else if let Some((tool, _)) = self.panel() {
            property.apply(&mut self.defaults[tool as usize]);
            if let Some(i) = self.selected {
                let mut m = self.items[i].clone();
                property.apply(&mut m.style);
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
    pub(crate) fn start_text(&mut self, p: Pt, index: Option<usize>) {
        self.active = Some(Text);
        self.edit(p, index);
        self.active = None;
    }
    /// 光标用 UTF-8 字节偏移表示，所有移动均保持在字符边界。
    pub(crate) fn insert(&mut self, s: &str) {
        if let Some(d) = self.draft.as_mut() {
            d.mark.content.insert_str(d.caret, s);
            d.caret += s.len();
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
        if !self.typing() {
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
            handle: None,
            visible: self.active.is_some_and(Tool::continuous),
        });
    }
    /// 开始调整命中对象，未命中控制点时移动整个对象。
    pub(crate) fn adjust(&mut self, p: Pt, i: usize, handle: Option<usize>) {
        self.edit(p, Some(i));
        self.gesture = Some(Gesture {
            start: p,
            last: p,
            tolerance: (0, 0),
            handle,
            visible: true,
        });
    }
    /// 预览时不写历史。框和箭头一旦越过起点容差便不再退回单击状态。
    pub(crate) fn track(&mut self, p: Pt, area: Area) {
        let (Some(g), Some(d)) = (&mut self.gesture, &mut self.draft) else {
            return;
        };
        let m = &mut d.mark;
        if let Some(i) = d.index {
            if let Some(id) = g.handle {
                m.resize(&self.items[i], id, (p.0 - g.start.0, p.1 - g.start.1), area);
            } else if p != g.last {
                m.translate((p.0 - g.last.0, p.1 - g.last.1), area);
            }
        } else if m.tool.continuous() {
            m.extend(g.last, p, area);
        } else {
            g.visible |=
                (p.0 - g.start.0).abs() > g.tolerance.0 || (p.1 - g.start.1).abs() > g.tolerance.1;
            m.b = geometry::clamp(p, area);
        }
        g.last = p;
    }
    /// 整笔移入屏幕间隙时舍弃预览，避免丢失可见马赛克。
    pub(crate) fn finish(&mut self, covered: impl FnOnce(&Mark) -> bool) {
        let Some(g) = self.gesture.take() else { return };
        let Some(d) = self.draft.take() else { return };
        if g.visible && d.mark.valid() && (d.mark.tool != Mosaic || covered(&d.mark)) {
            self.put(d.index, d.mark);
        }
    }
    /// 只退出当前一层，返回是否消费了本次取消。
    pub(crate) fn dismiss(&mut self) -> bool {
        if self.draft.take().is_some() {
            self.gesture = None;
            return true;
        }
        self.active.take().is_some() || self.selected.take().is_some()
    }
}
