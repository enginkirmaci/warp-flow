//! Layout calculation: where each step sits and how its links are routed.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use warp_flow_core::graph::{StepKind, Trigger, Workflow};

/// One node's box at the design's size: 168 × 48, the design's step row turned
/// on its side. [`Metrics`] carries the size a picture is drawn at.
pub const NODE_W: f32 = 168.;
pub const NODE_H: f32 = 48.;

/// The air a node leaves inside its box, either side of its text.
pub const NODE_PADDING: f32 = 10.;

/// The gap between two ranks, and between two steps in one rank. The horizontal
/// gap is wider because a loop turns in the space beside a box.
pub const GAP_X: f32 = 72.;
pub const GAP_Y: f32 = 24.;

/// Room beside the widest rank for a loop's lane when the boxes it passes
/// reach the picture's edge: at least this, and one lane step more for each
/// lane past the first.
pub const LOOP_ROOM: f32 = 56.;

/// The air the screen leaves around the picture: the scroller's padding.
pub const DIAGRAM_PADDING: f32 = 14.;

/// The gap between a node's right edge and the corridor a loop turns in.
/// Less than [`GAP_X`], so the corridor always runs between two boxes, never
/// through one.
const LOOP_CORRIDOR: f32 = 8.;

/// How far a loop's lane keeps from the boxes it passes: past the corridor it
/// turns in, so the loop's run has some length to it, and far enough that a
/// lane beside a box does not read as a second border on it.
pub(super) const LOOP_CLEAR: f32 = 24.;

/// The distance between two lanes — two loops busy over the same stretch of
/// the picture are two lines, not one — and the least a lane and a channel
/// through one rank keep apart. Also the widest spacing a step's right edge
/// gives the arrivals along it.
pub(super) const LANE_STEP: f32 = 14.;

/// The air a channel or a lane keeps from the picture's edges.
pub(super) const LANE_MARGIN: f32 = 12.;

/// The distance between two levels in one gap: two horizontal runs this far
/// apart read as two lines where one level would read as one.
pub(super) const TRACK_STEP: f32 = 10.;

/// How far a skipping dependency's channel keeps from every box it passes. A
/// line any closer reads as a second border on the box beside it.
pub(super) const CHANNEL_CLEAR: f32 = 16.;

/// The painted line's width, at the design's size.
pub(super) const STROKE_WIDTH: f32 = 1.5;

/// The length of each arm of an arrowhead, at the design's size.
pub(super) const ARROW_LENGTH: f32 = 9.;

/// Every length the picture is drawn from, at one scale.
///
/// The shell sizes everything through `theme::scaled`, so a larger text-size
/// setting makes a node's label grow; a box that stayed 168 × 48 while its
/// label grew would clip it. [`Metrics::base`] is the design as drawn,
/// [`Metrics::live`] is the same at the running text size, and [`layout_at`]
/// takes either — the layout math is a pure function of the workflow and the
/// metrics.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    /// One node's box.
    pub node_w: f32,
    pub node_h: f32,
    /// The air a node leaves inside its box, either side of its text.
    pub node_padding: f32,
    /// The gap between two ranks, and between two steps in one rank.
    pub gap_x: f32,
    pub gap_y: f32,
    /// Room beside the widest rank for a loop's lane outside the picture.
    pub loop_room: f32,
    /// The air the picture leaves around itself.
    pub diagram_padding: f32,
    /// The gap between a node's right edge and a loop's corridor.
    pub loop_corridor: f32,
    /// How far a loop's lane keeps from the boxes it passes.
    pub loop_clear: f32,
    /// The distance between two lanes.
    pub lane_step: f32,
    /// The air a channel or a lane keeps from the picture's edges.
    pub lane_margin: f32,
    /// The distance between two levels in one gap.
    pub track_step: f32,
    /// How far a skipping dependency's channel keeps from the boxes it passes.
    pub channel_clear: f32,
    /// The painted line's width.
    pub stroke_width: f32,
    /// The length of one arrowhead arm.
    pub arrow_length: f32,
}

impl Metrics {
    /// The design's own size, factor 1.
    pub fn base() -> Self {
        Self::at(1.)
    }

    /// The design scaled by `factor`: node size, gaps, lane room and stroke.
    pub fn at(factor: f32) -> Self {
        let scaled = |v: f32| v * factor;
        Self {
            node_w: scaled(NODE_W),
            node_h: scaled(NODE_H),
            node_padding: scaled(NODE_PADDING),
            gap_x: scaled(GAP_X),
            gap_y: scaled(GAP_Y),
            loop_room: scaled(LOOP_ROOM),
            diagram_padding: scaled(DIAGRAM_PADDING),
            loop_corridor: scaled(LOOP_CORRIDOR),
            loop_clear: scaled(LOOP_CLEAR),
            lane_step: scaled(LANE_STEP),
            lane_margin: scaled(LANE_MARGIN),
            track_step: scaled(TRACK_STEP),
            channel_clear: scaled(CHANNEL_CLEAR),
            stroke_width: scaled(STROKE_WIDTH),
            arrow_length: scaled(ARROW_LENGTH),
        }
    }

    /// The design at the running text size: the scale the rest of the shell
    /// measures through.
    pub fn live() -> Self {
        Self::at(crate::theme::scaled(1.))
    }
}

/// One step, placed.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// The index of the step in the graph's declaration order.
    pub index: usize,
    pub id: String,
    pub kind: StepKind,
    /// Whether the step runs once for every task.
    pub per_task: bool,
    /// Whether the step runs at all. A disabled step is drawn, but never runs.
    pub enabled: bool,
    /// The step's left edge, in the diagram's own coordinates.
    pub x: f32,
    /// The step's top edge.
    pub y: f32,
    /// The row the step sits in: one past its deepest dependency.
    pub rank: usize,
}

impl Node {
    /// The node's centre, which is where an edge starts and ends, at the
    /// picture's own scale.
    pub fn centre(&self, metrics: Metrics) -> (f32, f32) {
        (self.x + metrics.node_w / 2., self.y + metrics.node_h / 2.)
    }

    /// The node's second line: the compact vocabulary a 168-wide box fits.
    ///
    /// The kind is one word, and a marker says the one thing about the step a
    /// reader cannot see from the picture: `per task` when it runs for every
    /// task, `off` when it never runs (a disabled step has no cadence). Never
    /// a sentence — the lines already say the dependencies, and the lanes say
    /// the loops.
    pub fn meta(&self) -> String {
        let mut words = vec![kind_word(self.kind)];
        if !self.enabled {
            words.push("off");
        } else if self.per_task {
            words.push("per task");
        }
        words.join(" · ")
    }
}

/// The word a step kind shows on a node.
pub fn kind_word(kind: StepKind) -> &'static str {
    match kind {
        StepKind::Harness => "harness",
        StepKind::Gate => "gate",
        StepKind::Question => "question",
        StepKind::Merge => "merge",
        StepKind::Summary => "summary",
        StepKind::Cleanup => "cleanup",
    }
}

/// One connection, drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    /// The step the line leaves: the step a dependency is on, the sender of a
    /// loop.
    pub from: usize,
    /// The step the line reaches, and where its arrowhead is: the step that
    /// waits, for a dependency; the step the edge names, for a loop.
    pub to: usize,
    /// The edge's trigger, or `None` when the link is a dependency.
    pub trigger: Option<Trigger>,
    /// Whether the link is drawn as a loop on the right. A declared edge
    /// always is — the file says it is a return, so the picture says the same
    /// thing whatever the ranks — and so is a dependency on a step that is
    /// not strictly above, which only a cycle has (`validate` refuses those,
    /// but the editor draws one mid-edit).
    pub back: bool,
    /// Whether the link skips a rank: a dependency whose step that waits sits
    /// more than one rank below it, drawn around the boxes between the two rows
    /// rather than through them.
    pub long: bool,
    /// The x of the lane a routed link runs down, in diagram coordinates: for
    /// a loop, the lane beside the boxes it passes; for a skipping dependency,
    /// the channel beside the boxes it passes. `0.` for a link that has no
    /// lane.
    pub lane: f32,
    /// Where a routed link enters its target, as an offset from the middle of
    /// the edge it enters — the top edge for a dependency, the right edge for a
    /// loop — so two lines into one step are two arrivals rather than one
    /// arrowhead drawn twice.
    pub entry: f32,
    /// The y of the link's horizontal runs: the one in the gap below the rank
    /// it leaves and the one in the gap above the rank it enters. A loop has
    /// both when it turns beside a sibling; a loop that leaves and enters
    /// straight out of the side records both without using them. A dependency
    /// between neighbouring ranks has one, written twice; a straight line has
    /// none.
    pub runs: [f32; 2],
}

impl Link {
    /// Whether the line is routed around the boxes between its two ends — a
    /// loop on the right, or a skip's channel — rather than drawn through the
    /// gap it shares with its target.
    pub fn routed(&self) -> bool {
        self.back || self.long
    }
}

/// The picture: every node placed, every link routed.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub nodes: Vec<Node>,
    pub links: Vec<Link>,
    /// The diagram's size, including the room the routed links loop in.
    pub width: f32,
    pub height: f32,
    /// The measurements the picture was placed at.
    pub(super) metrics: Metrics,
}

impl Layout {
    /// The measurements the picture was placed at: a node's box, the gaps, the
    /// painted line's width.
    pub fn metrics(&self) -> Metrics {
        self.metrics
    }

    /// The node for `id`.
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|node| node.id == id)
    }

    /// The node's index in the diagram, by step id.
    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.nodes.iter().position(|node| node.id == id)
    }

    /// The width the diagram column needs: the picture plus the air the
    /// scroller leaves around it.
    ///
    /// The screen takes its column from this rather than from a number, so a
    /// fork the file draws is never clipped by a width chosen for the shipped
    /// pipeline.
    pub fn column_width(&self) -> f32 {
        self.width + 2. * self.metrics.diagram_padding
    }
}

/// Place `workflow` as a picture at the design's own size.
///
/// This is [`layout_at`] with [`Metrics::base`]: the layout math is a pure
/// function of the workflow, so a test or a probe compares pictures rather than
/// screens. The screen draws [`live_layout`], the same picture at the running
/// text size.
pub fn layout(workflow: &Workflow) -> Layout {
    layout_at(workflow, Metrics::base())
}

/// The picture as the shell draws it: [`layout_at`] at the running text size.
pub fn live_layout(workflow: &Workflow) -> Layout {
    layout_at(workflow, Metrics::live())
}

/// Place `workflow` as a picture drawn at `metrics`.
///
/// The graph is walked by declaration order and `depends_on` only — never by
/// the edges, which would make the picture's own order depend on the loops it
/// is drawing. A graph with a cycle (which `validate` refuses, but the editor
/// draws mid-edit) is laid out with every step in some rank rather than
/// recursing forever.
pub fn layout_at(workflow: &Workflow, metrics: Metrics) -> Layout {
    let m = metrics;
    let count = workflow.steps.len();
    if count == 0 {
        return Layout {
            nodes: Vec::new(),
            links: Vec::new(),
            width: 0.,
            height: 0.,
            metrics,
        };
    }

    // 1. Rank: one past the deepest dependency.
    let mut rank: Vec<usize> = vec![0; count];
    let rank_of: BTreeMap<&str, usize> = workflow
        .steps
        .iter()
        .enumerate()
        .map(|(index, step)| (step.id.as_str(), index))
        .collect();
    let mut settled = vec![false; count];
    for index in 0..count {
        rank[index] = rank_of_step(
            index,
            workflow,
            &rank_of,
            &mut rank,
            &mut settled,
            &mut Vec::new(),
        );
    }

    // 2. Order inside each rank, by the mean rank of the parents.
    let mut columns: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (index, level) in rank.iter().enumerate() {
        columns.entry(*level).or_default().push(index);
    }
    let parents = |index: usize| -> Vec<usize> {
        workflow
            .dependencies(&workflow.steps[index])
            .iter()
            .filter_map(|id| rank_of.get(id.as_str()).copied())
            .collect()
    };
    for members in columns.values_mut() {
        members.sort_by(|left, right| {
            let bary = |index: usize| {
                let parents = parents(index);
                if parents.is_empty() {
                    index as f32
                } else {
                    parents.iter().map(|parent| *parent as f32).sum::<f32>() / parents.len() as f32
                }
            };
            bary(*left)
                .partial_cmp(&bary(*right))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(left.cmp(right))
        });
    }

    // 3. Place: y from the rank, x from the order, centred on the parents. The
    //    rows are placed here and their heights are not known until the runs
    //    are (step 9), so every step starts at the top and moves down in step 10.
    let mut nodes: Vec<Option<Node>> = vec![None; count];
    let widest = columns.values().map(Vec::len).max().unwrap_or(1);
    let content_width = widest as f32 * m.node_w + (widest.saturating_sub(1)) as f32 * m.gap_x;
    for (row, members) in &columns {
        let count_in_row = members.len();
        let row_width =
            count_in_row as f32 * m.node_w + (count_in_row.saturating_sub(1)) as f32 * m.gap_x;
        // centre a short row in the widest one, so a single step under a fork
        // sits level with the middle of the fork instead of hanging left
        let left = (content_width - row_width) / 2.;
        for (position, index) in members.iter().enumerate() {
            let x = left + position as f32 * (m.node_w + m.gap_x);
            nodes[*index] = Some(Node {
                index: *index,
                id: workflow.steps[*index].id.clone(),
                kind: workflow.steps[*index].kind,
                per_task: workflow.steps[*index].per_task,
                enabled: workflow.steps[*index].enabled,
                x,
                y: 0.,
                rank: *row,
            });
        }
    }

    // A step with several parents is centred on them: a join should look like
    // a join, not like a branch that happens to sit left.
    let mut placed: Vec<Node> = nodes.into_iter().flatten().collect();
    placed.sort_by_key(|node| (node.rank, node.index));
    for index in 0..count {
        let parents = parents(index);
        if parents.len() < 2 {
            continue;
        }
        let mean = parents
            .iter()
            .filter_map(|parent| placed.iter().find(|node| node.index == *parent))
            .map(|parent| parent.x)
            .sum::<f32>()
            / parents.len() as f32;
        if let Some(node) = placed.iter_mut().find(|node| node.index == index) {
            node.x = mean.clamp(0., (content_width - m.node_w).max(0.));
        }
    }

    // Two steps centred on their parents can land on top of each other — two
    // joins whose parents interleave do — so a rank ends with its boxes a gap
    // apart, in reading order, and inside the picture.
    for row in placed.chunk_by_mut(|left, right| left.rank == right.rank) {
        row.sort_by(|left, right| {
            left.x
                .total_cmp(&right.x)
                .then(left.index.cmp(&right.index))
        });
        for at in 1..row.len() {
            let reach = row[at - 1].x + m.node_w + m.gap_x;
            if row[at].x < reach {
                row[at].x = reach;
            }
        }
        if let Some(last) = row.last() {
            let over = last.x + m.node_w - content_width;
            if over > 0. {
                for node in row.iter_mut() {
                    node.x -= over;
                }
            }
        }
    }

    // 4. Links: the dependencies a step *has* to be told apart by, then every
    //    declared edge. A dependency is drawn from the step waited for down to
    //    the step that waits, and skips a rank when the two are not in
    //    neighbouring ones.
    //
    //    The drawn dependencies are the covering relation of the order, not the
    //    whole of it: a step's `depends_on` is omitted almost everywhere, so it
    //    names every step above it, and most of those are reached through
    //    another one anyway. Drawing them all turns a pipeline into a circuit
    //    — the shipped template resolves to 27 dependencies, 14 of them
    //    implied. A line that another line already implies says nothing a
    //    reader needs, so an implied dependency is left out of the *picture*
    //    only: the scheduler still waits on everything `dependencies()`
    //    returns.
    let mut ancestor_memo: Vec<Option<BTreeSet<usize>>> = vec![None; count];
    let mut links: Vec<Link> = Vec::new();
    // `placed` is in rank order, so a step's declaration index is not its
    // position in it. A workflow may declare a step before the step it waits
    // for, and reading `placed[index]` as if it were would draw that
    // dependency backwards.
    let mut slot_of: Vec<usize> = vec![0; count];
    for (position, node) in placed.iter().enumerate() {
        slot_of[node.index] = position;
    }
    for (index, step) in workflow.steps.iter().enumerate() {
        let implied: BTreeSet<usize> = parents(index)
            .iter()
            .flat_map(|dependency| {
                ancestors(
                    workflow,
                    &rank_of,
                    &mut ancestor_memo,
                    &mut Vec::new(),
                    *dependency,
                )
            })
            .collect();
        for dependency in workflow.dependencies(step) {
            let Some(waits_for) = layout_index(&placed, &dependency) else {
                continue;
            };
            // `waits_for` is a position in `placed`; `index` and everything the
            // ancestor sets hold are declaration indices.
            let declared = placed[waits_for].index;
            if declared == index || implied.contains(&declared) {
                continue;
            }
            // A cycle has no step above, so a dependency on one that is not
            // strictly above is drawn as a loop, the way an edge is.
            let back = rank[declared] >= rank[index];
            let (from, to) = if back {
                (slot_of[index], waits_for)
            } else {
                (waits_for, slot_of[index])
            };
            links.push(Link {
                from,
                to,
                trigger: None,
                back,
                long: !back && rank[index] > rank[declared] + 1,
                lane: 0.,
                entry: 0.,
                runs: [0.; 2],
            });
        }
        for edge in &step.edges {
            let Some(target) = layout_index(&placed, &edge.to) else {
                continue;
            };
            links.push(Link {
                from: slot_of[index],
                to: target,
                trigger: Some(edge.when),
                // A back-edge is drawn as a loop even when its target happens
                // to sit far to the left, because the file says it is a return
                // and the picture must say the same thing.
                back: true,
                long: false,
                lane: 0.,
                entry: 0.,
                runs: [0.; 2],
            });
        }
    }

    // 5. A loop's lane. A loop runs up or down a lane to the right of the
    //    boxes it passes, and takes the nearest lane it fits in: its
    //    clearance from those boxes, which keeps a chain's loops beside the
    //    chain instead of out past a wider rank below it. Loops that pass the
    //    same boxes take the same lane, so their runs line up; two loops busy
    //    over the same stretch of a lane would run along one line, so the
    //    second takes a lane a step further out. A loop whose boxes reach the
    //    picture's edge has no lane inside it and takes one outside, below.
    let mut lanes: Vec<Lane> = Vec::new();
    let mut outside: Vec<(usize, (usize, usize))> = Vec::new();
    let loops: Vec<usize> = links
        .iter()
        .enumerate()
        .filter(|(_, link)| link.back)
        .map(|(number, _)| number)
        .collect();
    for number in loops {
        let link = &links[number];
        let (from, to) = (&placed[link.from], &placed[link.to]);
        let span = (from.rank.min(to.rank), from.rank.max(to.rank));
        let passes = |node: &Node| {
            (node.rank >= span.0 && node.rank < span.1)
                || node.index == from.index
                || node.index == to.index
        };
        let reach = placed
            .iter()
            .filter(|node| passes(node))
            .map(|node| node.x + m.node_w)
            .fold(f32::MIN, f32::max)
            + m.loop_clear;
        let lane = if let Some(lane) = lanes.iter_mut().find(|lane| {
            lane.x >= reach
                && lane
                    .busy
                    .iter()
                    .all(|(start, end)| *end < span.0 || span.1 < *start)
        }) {
            lane
        } else {
            let x = reach.max(lanes.last().map_or(0., |lane| lane.x + m.lane_step));
            if x > content_width - m.lane_margin {
                outside.push((number, span));
                continue;
            }
            lanes.push(Lane {
                x,
                busy: vec![span],
            });
            links[number].lane = x;
            continue;
        };
        lane.busy.push(span);
        links[number].lane = lane.x;
    }

    // 6. A dependency that skips a rank has boxes in its way. It runs down a
    //    channel of its own beside them, inside the picture when the ranks it
    //    passes leave room for one — and a lane step from every loop's lane it
    //    would otherwise run along; when they line up so that no channel runs
    //    through them all, it takes a lane outside the picture, on the side
    //    nearer its two steps.
    let mut taken: Vec<(usize, usize, f32)> = lanes
        .iter()
        .flat_map(|lane| {
            lane.busy
                .iter()
                .filter(|(low, high)| low < high)
                .map(move |(low, high)| (*low, high - 1, lane.x))
        })
        .collect();
    let mut beside: Vec<(usize, bool)> = Vec::new();
    for number in 0..links.len() {
        if !links[number].long {
            continue;
        }
        let from = placed[links[number].from].rank;
        let to = placed[links[number].to].rank;
        match passage(&placed, &links[number], &taken, content_width, m) {
            Passage::Through(x) => {
                links[number].lane = x;
                taken.push((from + 1, to - 1, x));
            }
            Passage::Beside(left) => beside.push((number, left)),
        }
    }

    // 7. Outside lanes: one column of empty space beside the widest rank for
    //    the routed links that need one — a loop whose boxes reach the
    //    picture's edge, on the right, and a skip with no channel inside the
    //    picture, on whichever side is nearer — so two lines sharing the
    //    picture's edge are still two lines. Loops that are not busy over the
    //    same stretch share a slot, as they share a lane inside. The room is
    //    charged only when there is such a line to draw. Everything is placed
    //    in the widest rank's own coordinates here; the left lanes' room is
    //    outside them, and the whole picture moves right by it at the end.
    let mut slots: Vec<Vec<(usize, usize)>> = Vec::new();
    let mut in_slot: Vec<(usize, usize)> = Vec::new();
    for (number, span) in outside {
        let slot = slots
            .iter()
            .position(|busy| {
                busy.iter()
                    .all(|(start, end)| *end < span.0 || span.1 < *start)
            })
            .unwrap_or_else(|| {
                slots.push(Vec::new());
                slots.len() - 1
            });
        slots[slot].push(span);
        in_slot.push((number, slot));
    }
    let loops = slots.len();
    let mut left: Vec<usize> = Vec::new();
    let mut skips: Vec<usize> = Vec::new();
    for (number, nearer_left) in beside {
        if nearer_left {
            left.push(number);
        } else {
            skips.push(number);
        }
    }
    let on_right = loops + skips.len();
    let (right_room, left_room) = (room(on_right, m), room(left.len(), m));
    if on_right > 0 {
        let lane = |slot: usize| {
            content_width + right_room / 2. - (on_right - 1) as f32 * m.lane_step / 2.
                + slot as f32 * m.lane_step
        };
        for (number, slot) in in_slot {
            links[number].lane = lane(slot);
        }
        for (at, number) in skips.iter().enumerate() {
            links[*number].lane = lane(loops + at);
        }
    }
    for (slot, number) in left.iter().enumerate() {
        links[*number].lane = -left_room / 2. + (left.len() - 1) as f32 * m.lane_step / 2.
            - slot as f32 * m.lane_step;
    }

    // 8. Arrivals. A routed link enters its target at its own point on the
    //    edge that faces it, so two lines into one step are two arrowheads
    //    rather than one drawn twice. One link into a step keeps the middle;
    //    several share the edge's inside air — a dependency's along the top,
    //    a loop's along the right. A dependency's point is the one its parent
    //    stands over, clamped into the edge, so a join's arrows line up with
    //    the steps they came from instead of turning into a cluster at the
    //    middle; parents that stand close together are spread a lane apart so
    //    their arrowheads stay distinct.
    let mut arrivals: BTreeMap<(bool, usize), Vec<usize>> = BTreeMap::new();
    for (number, link) in links.iter().enumerate() {
        arrivals
            .entry((link.back, link.to))
            .or_default()
            .push(number);
    }
    for ((back, _), mut numbers) in arrivals {
        if numbers.len() < 2 {
            continue;
        }
        if back {
            // A loop's arrivals share the right edge's inside air, evenly:
            // two arrowheads a lane step apart would read as one wide one, so
            // they take the most room the 48-tall box gives them.
            let edge = (m.node_h - 2. * m.node_padding).max(0.);
            let step = (edge / (numbers.len() - 1) as f32).min(2. * m.lane_step);
            for (slot, number) in numbers.iter().enumerate() {
                let offset = slot as f32 - (numbers.len() - 1) as f32 / 2.;
                links[*number].entry = offset * step;
            }
            continue;
        }
        // A dependency's arrival stands over its parent, clamped into the
        // top edge's inside air. A long link's drop comes down its channel, so
        // that is what it stands over. Parents close together keep at least
        // two lane steps between their arrowheads.
        let to = &placed[links[numbers[0]].to];
        let centre = to.x + m.node_w / 2.;
        let (low, high) = (
            to.x + m.node_padding - centre,
            to.x + m.node_w - m.node_padding - centre,
        );
        let desired = |number: usize| {
            let link = &links[number];
            let at = if link.long {
                link.lane
            } else {
                placed[link.from].x + m.node_w / 2.
            };
            at.clamp(centre + low, centre + high) - centre
        };
        numbers.sort_by(|left, right| {
            desired(*left)
                .total_cmp(&desired(*right))
                .then(left.cmp(right))
        });
        let separation = 2. * m.lane_step;
        let room = (numbers.len() - 1) as f32 * separation <= high - low;
        let mut at: Vec<f32> = numbers.iter().map(|number| desired(*number)).collect();
        if room {
            for slot in 1..at.len() {
                at[slot] = at[slot].max(at[slot - 1] + separation);
            }
            if let Some(last) = at.last_mut()
                && *last > high
            {
                *last = high;
                for slot in (0..at.len() - 1).rev() {
                    at[slot] = at[slot].min(at[slot + 1] - separation);
                }
            }
        } else {
            let step = (high - low) / (numbers.len() - 1) as f32;
            for (slot, x) in at.iter_mut().enumerate() {
                *x = low + slot as f32 * step;
            }
        }
        for (number, offset) in numbers.iter().zip(at) {
            links[*number].entry = offset;
        }
    }

    // 9. Runs. A dependency turns at right angles: a stem down from the step
    //    it leaves, a horizontal run in the gap between the two ranks, and a
    //    drop into the step that waits. A skip has a run below each of the two
    //    ranks as well, out to its channel and back in.
    //
    //    Two runs that meet and share no step never share a level: on one
    //    level they would read as a single line, and a stem or a drop arriving
    //    at another run's corner reads as a junction. The run that reaches
    //    furthest — counted the way it runs, so one that goes left is measured
    //    from the picture's right — takes the top level, and every run that
    //    meets one already placed goes below it. A line that stops short of
    //    where its neighbour starts then turns under that neighbour's stem,
    //    and its own drop begins below the neighbour's run, so the two never
    //    touch. A gap is made as tall as the levels it ends up with.
    //
    //    A cycle drawn mid-edit can leave a rank with no step in it, so the
    //    rows are counted up to the deepest rank and not by the ranks in use.
    let rows = rank.iter().copied().max().unwrap_or(0) + 1;
    let mut gaps: Vec<Vec<Run>> = vec![Vec::new(); rows - 1];
    for (number, link) in links.iter().enumerate() {
        if link.back {
            continue;
        }
        let stem = placed[link.from].x + m.node_w / 2.;
        let reaches = placed[link.to].x + m.node_w / 2. + link.entry;
        let mut add = |gap: usize, part: usize, stem: f32, drop: f32| {
            gaps[gap].push(Run {
                link: number,
                part,
                stem,
                drop,
            });
        };
        if link.long && link.lane != stem {
            add(placed[link.from].rank, 0, stem, link.lane);
        }
        if link.long {
            if link.lane != reaches {
                add(placed[link.to].rank - 1, 1, link.lane, reaches);
            }
        } else if stem != reaches {
            add(placed[link.from].rank, 0, stem, reaches);
        }
    }
    let mut levels: Vec<Vec<usize>> = gaps.iter().map(|runs| vec![0; runs.len()]).collect();
    for (gap, runs) in gaps.iter().enumerate() {
        let mut order: Vec<usize> = (0..runs.len()).collect();
        order.sort_by(|left, right| {
            runs[*right]
                .reach()
                .partial_cmp(&runs[*left].reach())
                .unwrap_or(Ordering::Equal)
                .then(left.cmp(right))
        });
        for (at, run) in order.iter().enumerate() {
            levels[gap][*run] = order[..at]
                .iter()
                .filter(|other| runs[*run].meets(&runs[**other], &links))
                .map(|other| levels[gap][*other] + 1)
                .max()
                .unwrap_or(0);
        }
    }
    // A step's runs leave its stem together whenever nothing is in the way: a
    // fork is one bar, not a branch off the stem on the way down.
    for gap in 0..gaps.len() {
        let runs = &gaps[gap];
        for (at, run) in runs.iter().enumerate() {
            let target = runs
                .iter()
                .enumerate()
                .filter(|(_, other)| links[other.link].from == links[run.link].from)
                .map(|(other, _)| levels[gap][other])
                .max()
                .unwrap_or(0);
            let level = levels[gap][at];
            let blocked = runs.iter().enumerate().any(|(other, other_run)| {
                matches!(levels[gap][other], between if level < between && between <= target)
                    && run.meets(other_run, &links)
            });
            if !blocked {
                levels[gap][at] = target;
            }
        }
    }

    // A loop turns in the middle of the gap under the rank it leaves and the
    // one under the rank it enters, and runs there from its corridor out to
    // its lane. A dependency's run that would cross that stretch of the gap
    // turns below it instead: the loop keeps the middle it has always had, the
    // dependency's levels start a half-gap further down, and the gap grows by
    // the room between. A loop leaving the last rank turns below the picture,
    // where no dependency runs.
    let mut crossed: Vec<Vec<(f32, f32)>> = vec![Vec::new(); gaps.len()];
    for link in links.iter().filter(|link| link.back) {
        let (from, to) = (&placed[link.from], &placed[link.to]);
        for (rank, corridor) in [
            (from.rank, from.x + m.node_w + m.loop_corridor),
            (to.rank, to.x + m.node_w + m.loop_corridor),
        ] {
            if rank < crossed.len() {
                crossed[rank].push((corridor.min(link.lane), corridor.max(link.lane)));
            }
        }
    }
    let below_loop: Vec<bool> = gaps
        .iter()
        .zip(&crossed)
        .map(|(runs, stretched)| {
            runs.iter().any(|run| {
                let (low, high) = (run.stem.min(run.drop), run.stem.max(run.drop));
                stretched
                    .iter()
                    .any(|(from, to)| low <= *to && *from <= high)
            })
        })
        .collect();

    // 10. Rows: each gap is one design's gap — and half again where a loop made
    //    the dependencies turn below it — and a track step more per level past
    //    the first, so every drop below the lowest run is as long as the
    //    arrowhead it carries.
    let tracks: Vec<usize> = levels
        .iter()
        .map(|gap| gap.iter().copied().max().map_or(0, |level| level + 1))
        .collect();
    let half_gap = m.gap_y / 2.;
    let under_loop = |gap: usize| if below_loop[gap] { half_gap } else { 0. };
    let mut top = 0.;
    let mut row_top = vec![0.; rows];
    for gap in 0..tracks.len() {
        row_top[gap] = top;
        top += m.node_h
            + m.gap_y
            + under_loop(gap)
            + tracks[gap].saturating_sub(1) as f32 * m.track_step;
    }
    row_top[rows - 1] = top;
    for node in &mut placed {
        node.y = row_top[node.rank];
    }
    for (gap, runs) in gaps.iter().enumerate() {
        for (at, run) in runs.iter().enumerate() {
            links[run.link].runs[run.part] = row_top[gap]
                + m.node_h
                + half_gap
                + under_loop(gap)
                + levels[gap][at] as f32 * m.track_step;
        }
    }
    for link in links.iter_mut().filter(|link| link.back) {
        link.runs = [
            placed[link.from].y + m.node_h + half_gap,
            placed[link.to].y + m.node_h + half_gap,
        ];
    }

    // The left lanes' room lies outside the widest rank's coordinates.
    for node in &mut placed {
        node.x += left_room;
    }
    for link in links.iter_mut().filter(|link| link.routed()) {
        link.lane += left_room;
    }

    // A link that leaves the last rank turns in the gap under it.
    let bottom_room = if links.iter().any(|link| link.back) {
        m.gap_y
    } else {
        0.
    };
    Layout {
        nodes: placed,
        links,
        width: left_room + content_width.max(m.node_w) + right_room,
        height: (top + m.node_h + bottom_room).max(m.node_h),
        metrics,
    }
}

/// Where a dependency that skips a rank comes down between the boxes it
/// passes.
#[derive(Debug, PartialEq)]
pub(super) enum Passage {
    /// A channel inside the picture, at this x.
    Through(f32),
    /// No channel runs through every rank it passes, so it takes a lane
    /// outside the picture: on the left when `true`, on the right when `false`.
    Beside(bool),
}

/// The channel a skipping dependency runs down, clear of every box in the
/// ranks it passes and a lane step from every channel already taken through
/// them. A channel shared with another line is worse than one of its own and
/// better than leaving the picture, so that is the order they are tried in.
pub(super) fn passage(
    nodes: &[Node],
    link: &Link,
    taken: &[(usize, usize, f32)],
    content_width: f32,
    m: Metrics,
) -> Passage {
    let from = &nodes[link.from];
    let to = &nodes[link.to];
    let (sender, reaches) = (from.x + m.node_w / 2., to.x + m.node_w / 2.);
    let passed: Vec<&Node> = nodes
        .iter()
        .filter(|node| node.rank > from.rank && node.rank < to.rank)
        .collect();
    let mut clear = vec![(m.lane_margin, content_width - m.lane_margin)];
    let mut alone = clear.clone();
    for node in &passed {
        let clearance = (
            node.x - m.channel_clear,
            node.x + m.node_w + m.channel_clear,
        );
        clear = without(clear, clearance);
        alone = without(alone, clearance);
    }
    for (first, last, x) in taken {
        if passed
            .iter()
            .any(|node| *first <= node.rank && node.rank <= *last)
        {
            clear = without(clear, (x - m.lane_step, x + m.lane_step));
        }
    }
    let free = if clear.is_empty() { alone } else { clear };
    let way = if sender <= reaches {
        (sender, reaches)
    } else {
        (reaches, sender)
    };
    if free.is_empty() {
        return Passage::Beside(way.0 < content_width - way.1);
    }
    Passage::Through(nearest(&free, way, sender, reaches))
}

/// The x a line runs down at: the sender's own middle when that is clear, so
/// that its stem simply continues; else the middle of the step it reaches, so
/// that its drop does; else the point of `free` nearest the `way` from one to
/// the other — the middle of the stretch they share, when they share one.
fn nearest(free: &[(f32, f32)], way: (f32, f32), sender: f32, reaches: f32) -> f32 {
    for middle in [sender, reaches] {
        if free
            .iter()
            .any(|(low, high)| *low <= middle && middle <= *high)
        {
            return middle;
        }
    }
    free.iter()
        .map(|&(low, high)| {
            if low <= way.1 && way.0 <= high {
                ((low.max(way.0) + high.min(way.1)) / 2., 0.)
            } else if high < way.0 {
                (high, way.0 - high)
            } else {
                (low, low - way.1)
            }
        })
        .min_by(|left, right| {
            left.1
                .partial_cmp(&right.1)
                .unwrap_or(Ordering::Equal)
                .then(left.0.total_cmp(&right.0))
        })
        .map_or(sender, |(x, _)| x)
}

/// `spans` with `blocked` taken out of each of them: what is left on either
/// side.
fn without(spans: Vec<(f32, f32)>, blocked: (f32, f32)) -> Vec<(f32, f32)> {
    spans
        .into_iter()
        .flat_map(|(low, high)| [(low, high.min(blocked.0)), (low.max(blocked.1), high)])
        .filter(|(low, high)| high - low > 0.)
        .collect()
}

/// The room the lanes need beside the widest rank: none without a lane, the
/// design's [`LOOP_ROOM`] for one, and one [`LANE_STEP`] more for each extra
/// one, with [`LANE_MARGIN`] either side.
fn room(lanes: usize, metrics: Metrics) -> f32 {
    if lanes == 0 {
        return 0.;
    }
    let steps = (lanes - 1) as f32 * metrics.lane_step;
    metrics.loop_room.max(steps + 2. * metrics.lane_margin)
}

/// A lane the loops run up and down inside the picture, and the stretches of
/// it they are busy over.
struct Lane {
    /// The lane's x, in the widest rank's own coordinates.
    x: f32,
    /// The gaps a loop's lane runs between, inclusive: from the one under its
    /// sender's rank to the one under its target's.
    busy: Vec<(usize, usize)>,
}

/// One horizontal run while the picture is being placed: which link it belongs
/// to, where it is entered from above and where it is left downwards.
#[derive(Clone, Copy)]
struct Run {
    link: usize,
    /// Which of the link's two runs it is: the one below the rank it leaves,
    /// or the one above the rank it enters.
    part: usize,
    stem: f32,
    drop: f32,
}

impl Run {
    /// Whether two runs would be mistaken for one line on the same level:
    /// their stretches meet, and no step says they belong together. A fork
    /// shares its stem and a join may share a bar, which is what they are.
    fn meets(&self, other: &Run, links: &[Link]) -> bool {
        if links[self.link].from == links[other.link].from
            || links[self.link].to == links[other.link].to
        {
            return false;
        }
        let (low, high) = (self.stem.min(self.drop), self.stem.max(self.drop));
        let (other_low, other_high) = (other.stem.min(other.drop), other.stem.max(other.drop));
        low <= other_high && other_low <= high
    }

    /// How far the run reaches, counted the way it runs: a run that goes left
    /// is measured from the picture's right.
    fn reach(&self) -> f32 {
        if self.drop >= self.stem {
            self.drop
        } else {
            -self.drop
        }
    }
}

/// The placed node index for a step id.
fn layout_index(nodes: &[Node], id: &str) -> Option<usize> {
    nodes.iter().position(|node| node.id == id)
}

/// Every step `index` waits for, directly or through another step.
///
/// The picture leaves out a dependency that another dependency of the same step
/// already reaches, so this is what decides which lines are worth drawing.
/// `memo` is per-layout, `walking` is the guard that keeps a cycle (which
/// `validate` refuses but the editor draws mid-edit) from recursing forever.
fn ancestors(
    workflow: &Workflow,
    rank_of: &BTreeMap<&str, usize>,
    memo: &mut [Option<BTreeSet<usize>>],
    walking: &mut Vec<usize>,
    index: usize,
) -> BTreeSet<usize> {
    if let Some(known) = &memo[index] {
        return known.clone();
    }
    if walking.contains(&index) {
        return BTreeSet::new();
    }
    walking.push(index);
    let mut out = BTreeSet::new();
    for dependency in workflow.dependencies(&workflow.steps[index]) {
        let Some(step) = rank_of.get(dependency.as_str()).copied() else {
            continue;
        };
        out.insert(step);
        out.extend(ancestors(workflow, rank_of, memo, walking, step));
    }
    walking.pop();
    memo[index] = Some(out.clone());
    out
}

/// A step's rank: one past the deepest of its dependencies.
///
/// `settled` is the guard that keeps a cycle (drawn mid-edit) from recursing
/// forever; `walking` is the guard that keeps one step from counting twice.
fn rank_of_step(
    index: usize,
    workflow: &Workflow,
    rank_of: &BTreeMap<&str, usize>,
    rank: &mut [usize],
    settled: &mut [bool],
    walking: &mut Vec<usize>,
) -> usize {
    if settled[index] {
        return rank[index];
    }
    if walking.contains(&index) {
        return 0;
    }
    walking.push(index);
    let mut deepest = 0;
    for dependency in workflow.dependencies(&workflow.steps[index]) {
        if let Some(dependency) = rank_of.get(dependency.as_str()).copied() {
            deepest = deepest
                .max(rank_of_step(dependency, workflow, rank_of, rank, settled, walking) + 1);
        }
    }
    walking.pop();
    rank[index] = deepest;
    settled[index] = true;
    deepest
}
