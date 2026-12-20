//! The workflow as a picture: nodes, the dependencies drawn downwards, and
//! back-edges.
//!
//! The editor and the run screen both need the same thing — a node-link diagram
//! that shows what the file says. The graph is a list of steps with
//! dependencies and a list of edges, and neither of those is a picture; this
//! module is where the list becomes one.
//!
//! # Layout
//!
//! Layered, top to bottom — the orientation a workflow reads in, and the one a
//! chain of twelve steps fits a side panel in:
//!
//! 1. **Rank** each step by the longest path from a root. A step's rank is one
//!    past the rank of its deepest dependency, so a chain is a column of rows
//!    and a fork opens a new column for each branch.
//! 2. **Order** the steps of a rank by the mean position of their parents — a
//!    single barycenter sweep, which is enough for the dozen-or-so steps a
//!    workflow has.
//! 3. **Place** them: `y` from the rank, `x` from the order, then centre each
//!    step on its parents so a join does not look like a branch.
//!
//! # Lines
//!
//! The picture is read the way the file is, downwards, and every arrowhead
//! says where the work goes next:
//!
//! - A **dependency** leaves the bottom of the step waited for and enters the
//!   top of the step that waits. The lines turn at right angles, in the gap
//!   between two ranks: a diagonal from box to box runs through its neighbours
//!   and meets them at the same point. A step with several dependents sends
//!   one stem down, which splits in the gap; a step that waits for several is
//!   entered once per dependency, at points of their own along its top edge,
//!   so a join is several arrowheads rather than one drawn on top of another.
//! - Every horizontal **run** sits on one of its gap's levels, and two runs
//!   that share no step never share one: on one level they would read as a
//!   single line. A gap is as tall as its levels need.
//! - A **back-edge** — an `edges = [{ to = … }]` entry — is drawn as a loop on
//!   the right: out of the sender's right side, around, and into the target's
//!   right side. The file says it is a return, so its arrowhead stays on the
//!   step it names however the ranks fall, and that is why the picture reads
//!   downwards while a loop climbs. That is the one shape the diagram exists
//!   to show. A loop enters its target at its own height on the target's
//!   right edge, so two loops into one step are two arrivals rather than one
//!   arrowhead drawn twice. Where nothing lies between a box and its lane the
//!   loop leaves and re-enters straight out of the side, a clean rectangle;
//!   beside a sibling it turns in the gap below its rank and runs through the
//!   corridor between the boxes. A dependency whose run would cross the
//!   stretch of gap a loop turns in turns below the loop instead, and the gap
//!   is that much taller. Its lane is the nearest one that clears the boxes it
//!   passes, inside the picture: a chain's loops stay beside the chain rather
//!   than out past a wider rank below it, and loops that pass the same boxes
//!   take the same lane, so their runs line up. Two loops busy over the same
//!   stretch of a lane take lanes a step apart, and only a loop whose boxes
//!   reach the picture's edge takes a lane outside it — which is why the
//!   layout leaves room to its right when there is such a loop.
//! - A **dependency that skips a rank** has boxes in its way, and a straight
//!   line between the two rows would run through every one of them. It runs
//!   down a channel of its own beside them instead, far enough from each box
//!   not to read as a second border on it — inside the picture when the ranks
//!   it passes leave room, and in a lane outside it, on the nearer side, when
//!   they do not — and turns back in at the top of the step that waits.
//!
//! # Scale
//!
//! The shell measures everything through `theme::scaled`, so a larger
//! text-size setting grows the labels inside the boxes. [`Metrics`] is every
//! length this module draws from at one scale: [`layout`] places the picture at
//! the design's own size, [`live_layout`] at the running one, and the layout
//! math is the same pure function either way.
//!
//! # Drawing
//!
//! Edges are painted on one [`canvas`]: a small number of elements rather than
//! one per edge, and the same trick `warpui-kit-diff` uses for its row washes.
//! The nodes are ordinary `div`s laid over the canvas by the caller, so they
//! keep their text, their hover, and their accessibility.

use gpui::prelude::*;
use gpui::{
    AnyElement, Background, Hsla, IntoElement, PathBuilder, Pixels, Point, Window, canvas, point,
    px,
};

mod diagram;
mod layout;
mod route;

pub use diagram::Diagram;
pub use layout::{
    DIAGRAM_PADDING, GAP_X, GAP_Y, LOOP_ROOM, Layout, Link, Metrics, NODE_H, NODE_PADDING, NODE_W,
    Node, kind_word, layout, layout_at, live_layout,
};
pub use route::{Stroke, stroke};

/// The angle between an arrowhead's arm and the line it ends: a direction, so
/// it does not scale.
const ARROW_SPREAD: f32 = 0.55;

/// Paint a layout's links as one canvas element.
///
/// `color` decides each link's stroke, so the caller can make a back-edge the
/// accent colour and a dependency the hairline. `offset` shifts the whole
/// picture, which is how the caller places the diagram inside a scrolled
/// container.
pub fn paint(
    layout: Layout,
    offset: (f32, f32),
    color: impl Fn(&Link) -> Hsla + 'static,
) -> AnyElement {
    let size = (layout.width, layout.height);
    let metrics = layout.metrics;
    canvas(
        move |_, _, _| {},
        move |bounds, _, window, _| {
            let origin = (
                f32::from(bounds.left()) + offset.0,
                f32::from(bounds.top()) + offset.1,
            );
            for link in &layout.links {
                let stroke = stroke(&layout, link);
                paint_stroke(window, origin, &stroke, color(link), metrics);
            }
        },
    )
    .w(px(size.0))
    .h(px(size.1))
    .into_any_element()
}

/// One stroke: the line, then its arrowhead.
fn paint_stroke(
    window: &mut Window,
    origin: (f32, f32),
    stroke: &Stroke,
    color: Hsla,
    metrics: Metrics,
) {
    let mut builder = PathBuilder::stroke(px(metrics.stroke_width));
    let first = stroke.points.first().copied().unwrap_or((0., 0.));
    builder.move_to(to_point(origin, first));
    // A right-angle corner or a straight run: both are polylines, and a
    // polyline through every point keeps a loop's lane crisp rather than
    // rounding it into a blob.
    for point in stroke.points.iter().skip(1) {
        builder.line_to(to_point(origin, *point));
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, Background::from(color));
    }

    // The arrowhead: two short arms back from the tip, one path each.
    //
    // Neither a filled triangle (`PathBuilder::fill` + `add_polygon`) nor the
    // arms folded into the line's own path draws anything here — both were
    // checked by reading the pixels of a link's tip, where the line ended and
    // the next box began with no widening between them. One stroke path per
    // arm is the shape of path this gpui does paint, so the arrowhead is built
    // the way the line is.
    let ((tip_x, tip_y), angle) = stroke.arrow;
    let length = metrics.arrow_length;
    for side in [-1.0_f32, 1.0] {
        let arm = angle + std::f32::consts::PI + side * ARROW_SPREAD;
        let mut head = PathBuilder::stroke(px(metrics.stroke_width));
        head.move_to(to_point(origin, (tip_x, tip_y)));
        head.line_to(to_point(
            origin,
            (tip_x + length * arm.cos(), tip_y + length * arm.sin()),
        ));
        if let Ok(path) = head.build() {
            window.paint_path(path, Background::from(color));
        }
    }
}

/// A diagram coordinate as an absolute point.
fn to_point(origin: (f32, f32), local: (f32, f32)) -> Point<Pixels> {
    point(px(origin.0 + local.0), px(origin.1 + local.1))
}

/// The element's bounds in diagram coordinates, for hit-testing a click.
///
/// The caller lays its node `div`s over the canvas with these; a helper keeps
/// the two from drifting apart.
pub fn node_style(node: &Node) -> (Pixels, Pixels) {
    (px(node.x), px(node.y))
}

#[cfg(test)]
mod tests;
