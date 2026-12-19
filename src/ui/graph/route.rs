//! Routing geometry: the polyline and arrowhead each link is painted as.

use super::layout::{Layout, Link, Metrics, Node};

/// One link as the paint pass needs it: where it starts, where it goes, and
/// where its arrowhead points.
#[derive(Clone, Debug)]
pub struct Stroke {
    /// The points the line passes through, in diagram coordinates.
    pub points: Vec<(f32, f32)>,
    /// The arrowhead's tip and the direction it points in (radians, with 0
    /// pointing right and y growing downwards).
    pub arrow: ((f32, f32), f32),
}

/// The line one link is drawn as.
///
/// A dependency runs downwards, the way the file is read: out of the bottom of
/// the step waited for, across the gap on its level, and into the top of the
/// step that waits, at the arrival [`Link::entry`] gives it. A line whose two
/// ends share a middle is the one straight segment between them.
///
/// A back-edge — or, in a cycle the editor draws mid-edit, a dependency on a
/// step that is not above — leaves the sender's right side, runs up or down
/// its own lane, and enters the target's right side: the loop shape a
/// flowchart draws, with its arrowhead on the step the edge names. Where a
/// sibling sits between a box and the lane, the end turns through the gap
/// below its rank and the corridor between the two boxes first, so it never
/// crosses the sibling's box.
///
/// Every horizontal run is in a rank gap, which no node occupies, and every
/// vertical run is either in a lane placed outside the boxes it passes or in
/// the space beside one box. That is what keeps a line from crossing a node's
/// box: it touches only the boxes it runs beside.
pub fn stroke(layout: &Layout, link: &Link) -> Stroke {
    let m = layout.metrics;
    let from = &layout.nodes[link.from];
    let to = &layout.nodes[link.to];
    if link.back {
        // A return goes out of the sender's right side, around the outside of
        // the column, and back into the target's right side. Where no step
        // sits between a box and its lane, it leaves and enters straight out
        // of the side; beside a sibling it uses the corridor between the two
        // boxes and the gap below its rank, because the lane itself is beyond
        // that sibling and crossing its box is not an option.
        let exit_x = from.x + m.node_w;
        let enter_x = to.x + m.node_w;
        let start = (exit_x, from.y + m.node_h / 2.);
        let end = (enter_x, to.y + m.node_h / 2. + link.entry);
        let clear = |node: &Node| lane_clear(&layout.nodes, node, link.lane, m);
        let exit = if clear(from) {
            vec![start, (link.lane, start.1)]
        } else {
            vec![
                start,
                (exit_x + m.loop_corridor, start.1),
                (exit_x + m.loop_corridor, link.runs[0]),
                (link.lane, link.runs[0]),
            ]
        };
        let enter = if clear(to) {
            vec![(link.lane, end.1), end]
        } else {
            vec![
                (link.lane, link.runs[1]),
                (enter_x + m.loop_corridor, link.runs[1]),
                (enter_x + m.loop_corridor, end.1),
                end,
            ]
        };
        let points = polyline(exit.into_iter().chain(enter).collect::<Vec<_>>());
        return Stroke {
            points,
            arrow: (end, std::f32::consts::PI),
        };
    }
    let start = (from.x + m.node_w / 2., from.y + m.node_h);
    let end = (to.x + m.node_w / 2. + link.entry, to.y);
    let points = if link.long {
        polyline([
            start,
            (start.0, link.runs[0]),
            (link.lane, link.runs[0]),
            (link.lane, link.runs[1]),
            (end.0, link.runs[1]),
            end,
        ])
    } else {
        polyline([start, (start.0, link.runs[0]), (end.0, link.runs[0]), end])
    };
    Stroke {
        points,
        arrow: (end, std::f32::consts::PI / 2.),
    }
}

/// The points a line is drawn through. A point that repeats the last one, or
/// lies past it on the same stretch, extends the line instead of adding a
/// corner to it — a channel on a step's own middle is a straight stem, and a
/// lane on a run's own level is a right angle with one leg of no length.
fn polyline(points: impl IntoIterator<Item = (f32, f32)>) -> Vec<(f32, f32)> {
    let mut out: Vec<(f32, f32)> = Vec::new();
    for point in points {
        let straight = match out.as_slice() {
            [.., before, last] => {
                (before.0 == last.0 && last.0 == point.0)
                    || (before.1 == last.1 && last.1 == point.1)
            }
            _ => false,
        };
        if straight {
            if let Some(last) = out.last_mut() {
                *last = point;
            }
        } else if out.last() != Some(&point) {
            out.push(point);
        }
    }
    out
}

/// Whether a loop can leave or enter `node` straight from its side to `lane`:
/// no other box on the node's rank sits between the two. Beside a sibling the
/// line has to turn in the gap first, through the corridor between the boxes.
fn lane_clear(nodes: &[Node], node: &Node, lane: f32, metrics: Metrics) -> bool {
    let right = node.x + metrics.node_w;
    lane > right
        && nodes.iter().all(|other| {
            other.index == node.index
                || other.rank != node.rank
                || other.x <= right
                || other.x > lane + metrics.stroke_width
        })
}
