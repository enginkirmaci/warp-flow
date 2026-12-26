use super::layout::{
    ARROW_LENGTH, CHANNEL_CLEAR, LANE_MARGIN, LANE_STEP, LOOP_CLEAR, Passage, STROKE_WIDTH,
    TRACK_STEP, passage,
};
use super::*;
use warp_flow_core::graph::{StepKind, Workflow};

fn graph(text: &str) -> Workflow {
    let workflow = Workflow::parse(text).expect("parses");
    workflow.validate().expect("validates");
    workflow
}

/// The line from step `from` to step `to`: for a dependency, the step
/// waited for and the step that waits.
fn link<'a>(layout: &'a Layout, from: &str, to: &str) -> &'a Link {
    layout
        .links
        .iter()
        .find(|link| layout.nodes[link.from].id == from && layout.nodes[link.to].id == to)
        .unwrap_or_else(|| panic!("the {from} -> {to} line"))
}

/// [`layout`] under a name a test's own `layout` binding does not shadow,
/// for the tests that lay out a second picture.
fn picture(workflow: &Workflow) -> Layout {
    layout(workflow)
}

/// Every picture the tests look at.
fn pictures() -> Vec<(&'static str, Workflow)> {
    vec![
        ("diagram", diagram()),
        ("fork", fork()),
        ("shipped", shipped()),
        ("staggered", staggered()),
        ("boxed, root first", boxed(true)),
        ("boxed, root last", boxed(false)),
        ("skip", skip()),
        ("roomy", roomy()),
        ("lined up", lined_up()),
    ]
}

/// The diagram in the review request: a fork, a join, a back-edge from the
/// join into one branch, and a second back-edge from a chain's end to its
/// start.
fn diagram() -> Workflow {
    graph(
        r#"
schema = 3
name = "diagram"
revision = 1

[[step]]
id = "a"
kind = "harness"
skill = "analyze"

[[step]]
id = "b"
kind = "harness"
skill = "analyze"
depends_on = ["a"]

[[step]]
id = "c"
kind = "harness"
skill = "code"
depends_on = ["b"]

[[step]]
id = "d"
kind = "harness"
skill = "code"
depends_on = ["b"]

[[step]]
id = "e"
kind = "harness"
skill = "code"
depends_on = ["c"]

[[step]]
id = "f"
kind = "harness"
skill = "code"
depends_on = ["d"]

[[step]]
id = "g"
kind = "harness"
skill = "review"
produces = "g.md"
depends_on = ["e", "f"]
edges = [{ to = "d", when = "verdict_changes" }]

[[step]]
id = "h"
kind = "harness"
skill = "code"
depends_on = ["g"]

[[step]]
id = "i"
kind = "harness"
skill = "code"
depends_on = ["g"]

[[step]]
id = "j"
kind = "harness"
skill = "review"
produces = "j.md"
depends_on = ["h"]
edges = [{ to = "h", when = "verdict_changes" }]
"#,
    )
}

/// A fork of three: the widest shape the column has to hold, and the reason
/// the screen's old fixed 520-point column was too narrow.
fn fork() -> Workflow {
    graph(
        r#"
schema = 3
name = "fork"
revision = 1

[[step]]
id = "root"
kind = "harness"
skill = "analyze"

[[step]]
id = "left"
kind = "harness"
skill = "code"
depends_on = ["root"]

[[step]]
id = "middle"
kind = "harness"
skill = "code"
depends_on = ["root"]

[[step]]
id = "right"
kind = "harness"
skill = "review"
depends_on = ["root"]

[[step]]
id = "join"
kind = "harness"
skill = "code"
depends_on = ["left", "middle", "right"]
"#,
    )
}

/// The pipeline this repository ships: a chain, five loops — the rejected
/// plan's way back to `analyze` and each gate's and the review's way back
/// to `code` — the merge's fork into the conflict step, the gate fixer and
/// the summary, and the close under the fork: the result approval and the
/// cleanup it names. It is the picture the run screen draws for this
/// repository's own runs.
fn shipped() -> Workflow {
    graph(include_str!("../../../.flow/workflow.toml"))
}

/// A skip over one rank that is wider than the two steps it joins: the
/// channel between that rank's boxes is the only way through.
fn skip() -> Workflow {
    graph(
        r#"
schema = 3
name = "skip"
revision = 1

[[step]]
id = "a"
kind = "harness"
skill = "analyze"
depends_on = []

[[step]]
id = "c"
kind = "harness"
skill = "code"
depends_on = []

[[step]]
id = "b"
kind = "harness"
skill = "code"
depends_on = ["a"]

[[step]]
id = "d"
kind = "harness"
skill = "code"
depends_on = ["c"]

[[step]]
id = "deep"
kind = "harness"
skill = "review"
produces = "deep.md"
depends_on = ["a", "d"]
"#,
    )
}

/// A skip with room to spare: the ranks around the widest one are narrow,
/// so the channel stays inside the picture.
fn roomy() -> Workflow {
    graph(
        r#"
schema = 3
name = "skip-inside"
revision = 1

[[step]]
id = "a"
kind = "harness"
skill = "analyze"
depends_on = []

[[step]]
id = "c"
kind = "harness"
skill = "code"
depends_on = []

[[step]]
id = "b"
kind = "harness"
skill = "code"
depends_on = ["a"]

[[step]]
id = "deep"
kind = "harness"
skill = "review"
produces = "deep.md"
depends_on = ["b", "c"]

[[step]]
id = "tail-left"
kind = "harness"
skill = "code"
depends_on = ["deep"]

[[step]]
id = "tail-mid"
kind = "harness"
skill = "code"
depends_on = ["deep"]

[[step]]
id = "tail-right"
kind = "harness"
skill = "code"
depends_on = ["deep"]
"#,
    )
}

/// A chain of five with a wide rank under it, so there is room beside
/// every loop: `b` returns to `a`, `d` to `c`, and `e` to `c` two ranks up.
fn lined_up() -> Workflow {
    graph(
        r#"
schema = 3
name = "lined-up"
revision = 1

[[step]]
id = "a"
kind = "harness"
skill = "analyze"
depends_on = []

[[step]]
id = "b"
kind = "harness"
skill = "review"
produces = "b.md"
edges = [{ to = "a", when = "verdict_changes" }]

[[step]]
id = "c"
kind = "harness"
skill = "code"

[[step]]
id = "d"
kind = "harness"
skill = "review"
produces = "d.md"
edges = [{ to = "c", when = "verdict_changes" }]

[[step]]
id = "e"
kind = "harness"
skill = "review"
produces = "e.md"
edges = [{ to = "c", when = "verdict_changes" }]

[[step]]
id = "tail-left"
kind = "harness"
skill = "code"
depends_on = ["e"]

[[step]]
id = "tail-mid"
kind = "harness"
skill = "code"
depends_on = ["e"]

[[step]]
id = "tail-right"
kind = "harness"
skill = "code"
depends_on = ["e"]
"#,
    )
}

/// Two steps over four. `a` reaches past its own middle to `e`, and `e`'s
/// middle is `b`'s: on one level `a`'s drop would continue `b`'s stem, and
/// read as one line through both.
fn staggered() -> Workflow {
    graph(
        r#"
schema = 3
name = "staggered"
revision = 1

[[step]]
id = "a"
kind = "harness"
skill = "analyze"
depends_on = []

[[step]]
id = "b"
kind = "harness"
skill = "analyze"
depends_on = []

[[step]]
id = "c"
kind = "harness"
skill = "code"
depends_on = ["a"]

[[step]]
id = "d"
kind = "harness"
skill = "code"
depends_on = ["a"]

[[step]]
id = "e"
kind = "harness"
skill = "code"
depends_on = ["a"]

[[step]]
id = "f"
kind = "harness"
skill = "code"
depends_on = ["b"]
"#,
    )
}

/// A skip over a fork and the join under it. The fork's two boxes and the
/// join's one line up so that no channel runs through both ranks, and the
/// line has to leave the picture. `root_first` declares the root it leaves
/// on the left, so the lane it takes is the left one.
fn boxed(root_first: bool) -> Workflow {
    let root = r#"
[[step]]
id = "g"
kind = "harness"
skill = "analyze"
depends_on = []
"#;
    let first = r#"
[[step]]
id = "a"
kind = "harness"
skill = "analyze"
depends_on = []
"#;
    let rest = r#"
[[step]]
id = "b"
kind = "harness"
skill = "code"
depends_on = ["a"]

[[step]]
id = "c"
kind = "harness"
skill = "code"
depends_on = ["a"]

[[step]]
id = "d"
kind = "harness"
skill = "code"
depends_on = ["b", "c"]

[[step]]
id = "f"
kind = "harness"
skill = "code"
depends_on = ["g", "d"]
"#;
    let (left, right) = if root_first {
        (root, first)
    } else {
        (first, root)
    };
    graph(&format!(
        "schema = 3\nname = \"boxed\"\nrevision = 1\n{left}{right}{rest}"
    ))
}

#[test]
fn a_chain_gets_one_column_per_step() {
    let workflow = graph(
        r#"
schema = 3
name = "t"
revision = 1
[[step]]
id = "one"
kind = "harness"
skill = "a"
[[step]]
id = "two"
kind = "harness"
skill = "a"
[[step]]
id = "three"
kind = "harness"
skill = "a"
"#,
    );
    let layout = layout(&workflow);
    let ranks: Vec<usize> = layout.nodes.iter().map(|node| node.rank).collect();
    assert_eq!(ranks, vec![0, 1, 2], "a chain is a column of rows");

    // and it is drawn as the straight lines down that column, each with
    // its arrowhead on the step it reaches
    for (from, to) in [("one", "two"), ("two", "three")] {
        let link = link(&layout, from, to);
        let drawn = stroke(&layout, link);
        let (from, to) = (layout.node(from).unwrap(), layout.node(to).unwrap());
        assert_eq!(drawn.points.len(), 2, "no corner in a straight line");
        assert_eq!(drawn.points[0], (from.x + NODE_W / 2., from.y + NODE_H));
        assert_eq!(drawn.points[1], (to.x + NODE_W / 2., to.y));
        assert_eq!(drawn.arrow.0, drawn.points[1]);
        assert_eq!(drawn.arrow.1, std::f32::consts::FRAC_PI_2, "pointing down");
    }
}

#[test]
fn a_fork_opens_one_column_and_a_join_closes_it() {
    let layout = layout(&diagram());
    let rank = |id: &str| layout.node(id).expect(id).rank;
    assert!(rank("b") > rank("a"));
    assert_eq!(rank("c"), rank("d"), "the fork's branches share a column");
    assert!(rank("e") > rank("c"));
    assert!(rank("g") > rank("e"), "the join sits past both branches");
    assert!(rank("h") > rank("g"));
    assert!(rank("i") > rank("g"));
}

#[test]
fn the_two_loops_are_drawn_as_back_links() {
    let layout = layout(&diagram());
    let back: Vec<(String, String)> = layout
        .links
        .iter()
        .filter(|link| link.back)
        .map(|link| {
            (
                layout.nodes[link.from].id.clone(),
                layout.nodes[link.to].id.clone(),
            )
        })
        .collect();
    assert!(
        back.contains(&("g".to_owned(), "d".to_owned())),
        "the join loops back into a branch: {back:?}"
    );
    assert!(
        back.contains(&("j".to_owned(), "h".to_owned())),
        "the chain's end loops back to its start: {back:?}"
    );
    assert_eq!(back.len(), 2, "a dependency is never a back-link");
}

#[test]
fn a_back_link_leaves_and_re_enters_on_the_right() {
    let layout = layout(&diagram());
    let link = layout
        .links
        .iter()
        .find(|link| link.back && layout.nodes[link.from].id == "g")
        .expect("the g -> d loop");
    let stroke = stroke(&layout, link);
    let from = &layout.nodes[link.from];
    let to = &layout.nodes[link.to];
    assert_eq!(
        stroke.points.first().copied(),
        Some((from.x + NODE_W, from.y + NODE_H / 2.)),
        "the loop leaves the sender's right edge"
    );
    assert_eq!(
        stroke.points.last().copied(),
        Some((to.x + NODE_W, to.y + NODE_H / 2.)),
        "and re-enters the target's right edge"
    );
    assert!(
        stroke.points.iter().any(|(x, _)| *x > from.x + NODE_W),
        "it runs out to its lane on the right"
    );
}

#[test]
fn a_loop_keeps_its_arrow_on_the_step_the_edge_names() {
    // The picture's arrows point down, but an edge says "go back to": the
    // loop climbs, and its arrowhead is on the step the file names.
    let layout = layout(&shipped());
    for (sender, named) in [("approve-plan", "analyze"), ("review", "code")] {
        let link = link(&layout, sender, named);
        assert!(link.back, "an edge is a loop however the ranks fall");
        assert!(
            link.trigger.is_some(),
            "and it is the edge, trigger and all"
        );
        let drawn = stroke(&layout, link);
        let named = layout.node(named).unwrap();
        assert_eq!(
            drawn.arrow.0,
            (named.x + NODE_W, named.y + NODE_H / 2. + link.entry),
            "the arrowhead is on `{}`'s right edge",
            named.id
        );
        assert_eq!(
            drawn.arrow.1,
            std::f32::consts::PI,
            "pointing left, into it"
        );
        assert!(
            layout.nodes[link.from].y > layout.nodes[link.to].y,
            "a loop climbs: the sender sits below the step it names"
        );
    }
}

#[test]
fn a_loop_with_room_leaves_and_enters_straight() {
    // A chain's loops have no sibling between the box and their lane, so
    // they are clean rectangles: level out of the sender's side, up the
    // lane, and level back into the target's side. The old corridor hooks
    // put a kink a few points beside every box and made two loops into one
    // step share the same final run.
    let layout = layout(&shipped());
    for (sender, target) in [("approve-plan", "analyze"), ("review", "code")] {
        let link = link(&layout, sender, target);
        let from = &layout.nodes[link.from];
        let to = &layout.nodes[link.to];
        let start = (from.x + NODE_W, from.y + NODE_H / 2.);
        let end = (to.x + NODE_W, to.y + NODE_H / 2. + link.entry);
        let drawn = stroke(&layout, link);
        assert_eq!(
            drawn.points,
            vec![start, (link.lane, start.1), (link.lane, end.1), end,],
            "the {sender} -> {target} loop is four clean runs"
        );
    }
}

#[test]
fn two_loops_into_one_step_keep_their_own_arrival_lines() {
    let workflow = graph(
        r#"
schema = 3
name = "two-loops"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"

[[step]]
id = "review"
kind = "harness"
skill = "review"
produces = "review.md"
edges = [{ to = "code", when = "verdict_changes" }]

[[step]]
id = "test"
kind = "gate"
command = "true"
edges = [{ to = "code", when = "gate_failed" }]
"#,
    );
    let layout = layout(&workflow);
    let code = layout.node("code").expect("code");
    let loops: Vec<&Link> = layout
        .links
        .iter()
        .filter(|link| link.back && layout.nodes[link.to].id == "code")
        .collect();
    assert_eq!(loops.len(), 2, "the fixture's two loops target `code`");
    for link in loops {
        let from = &layout.nodes[link.from];
        let drawn = stroke(&layout, link);
        assert_eq!(
            drawn.points.len(),
            4,
            "{} -> code leaves and enters straight",
            from.id
        );
        assert_eq!(
            drawn.points[2],
            (link.lane, code.y + NODE_H / 2. + link.entry),
            "{} -> code arrives on its own lane and its own height",
            from.id
        );
    }
}

#[test]
fn a_fork_shares_one_stem() {
    // The merge forks into the conflict step, the gate fixer and the
    // summary. The summary hands to the person's result approval and the
    // cleanup names that approval, so the close sits in a chain below the
    // fork instead of joining its bar.
    let layout = layout(&shipped());
    let merge = layout.node("merge").unwrap();
    let mut bars = Vec::new();
    for name in ["resolve-conflict", "fix-gates", "summary"] {
        let link = link(&layout, "merge", name);
        assert!(!link.back && !link.long);
        let drawn = stroke(&layout, link);
        assert_eq!(
            drawn.points[0],
            (merge.x + NODE_W / 2., merge.y + NODE_H),
            "`{name}`'s line leaves the merge's bottom middle"
        );
        let end = layout.node(name).unwrap();
        assert_eq!(
            drawn.points.last().copied(),
            Some((end.x + NODE_W / 2., end.y)),
            "and drops into `{name}`'s top middle"
        );
        // The middle step is directly under the merge, so its line is the
        // straight stem; the outer two turn out and back in on one bar.
        match drawn.points.len() {
            2 => assert_eq!(name, "fix-gates", "only the middle line is straight"),
            4 => {
                assert_eq!(drawn.points[1].0, drawn.points[0].0, "straight down");
                assert_eq!(
                    drawn.points[2].0, drawn.points[3].0,
                    "and straight down again"
                );
                bars.push(drawn.points[1].1);
            }
            len => panic!("`{name}`'s line has {len} points"),
        }
    }
    assert_eq!(
        bars.len(),
        2,
        "two turning lines and one straight stem: {bars:?}"
    );
    assert_eq!(
        bars[0], bars[1],
        "the two turning runs are one bar: {bars:?}"
    );
    let to_approval = link(&layout, "summary", "approve-result");
    assert!(
        !to_approval.back && !to_approval.long,
        "the result approval waits for the summary: one rank, no skipped line"
    );
    let to_cleanup = link(&layout, "approve-result", "cleanup");
    assert!(
        !to_cleanup.back && !to_cleanup.long,
        "the cleanup waits for the approval: one rank, no skipped line"
    );
}

#[test]
fn a_join_gives_each_line_its_own_arrival() {
    // Two lines into one step used to meet at the same point, and one
    // arrowhead was drawn on top of the other.
    let layout = layout(&fork());
    let join = layout.node("join").unwrap();
    let tips: Vec<(f32, f32)> = ["left", "middle", "right"]
        .iter()
        .map(|from| stroke(&layout, link(&layout, from, "join")).arrow.0)
        .collect();
    for &(x, y) in &tips {
        assert_eq!(y, join.y, "each arrives on the top edge");
        assert!(
            x > join.x && x < join.x + NODE_W,
            "inside the box it enters: {x}"
        );
    }
    assert!(
        tips[0].0 < tips[1].0 && tips[1].0 < tips[2].0,
        "the three arrive in the order they sit: {tips:?}"
    );
    for (from, (x, _)) in ["left", "middle", "right"].iter().zip(tips.iter()) {
        let parent = layout.node(from).unwrap();
        let aligned =
            (parent.x + NODE_W / 2.).clamp(join.x + NODE_PADDING, join.x + NODE_W - NODE_PADDING);
        assert_eq!(*x, aligned, "{from}'s arrow lines up with its parent");
    }

    let joined = picture(&diagram());
    let tips: Vec<f32> = ["e", "f"]
        .iter()
        .map(|from| stroke(&joined, link(&joined, from, "g")).arrow.0.0)
        .collect();
    assert_ne!(tips[0], tips[1], "and so do the join's two branches");
}

#[test]
fn every_dependency_arrow_points_down() {
    for (name, workflow) in pictures() {
        let layout = layout(&workflow);
        let dependencies: Vec<&Link> = layout.links.iter().filter(|link| !link.back).collect();
        assert!(!dependencies.is_empty(), "{name}");
        for link in dependencies {
            let drawn = stroke(&layout, link);
            let from = &layout.nodes[link.from];
            let to = &layout.nodes[link.to];
            assert_eq!(
                drawn.points.first(),
                Some(&(from.x + NODE_W / 2., from.y + NODE_H)),
                "{name}: {} -> {} leaves the step waited for at its bottom",
                from.id,
                to.id
            );
            assert_eq!(
                drawn.arrow.0,
                (to.x + NODE_W / 2. + link.entry, to.y),
                "{name}: {} -> {} reaches the step that waits at its top",
                from.id,
                to.id
            );
            assert_eq!(
                drawn.arrow.1,
                std::f32::consts::FRAC_PI_2,
                "{name}: {} -> {} points down, the way the file is read",
                from.id,
                to.id
            );
            assert!(
                to.y > from.y,
                "{name}: the step that waits sits below the step it waits for"
            );
        }
    }
}

#[test]
fn every_node_has_room_inside_the_diagram() {
    let layout = layout(&diagram());
    for node in &layout.nodes {
        assert!(node.x >= 0., "{} starts inside the diagram", node.id);
        assert!(
            node.x + NODE_W <= layout.width,
            "{} ends inside the diagram",
            node.id
        );
        assert!(node.y >= 0., "{} sits inside the diagram", node.id);
        assert!(
            node.y + NODE_H <= layout.height,
            "{} is not cut off at the bottom",
            node.id
        );
    }
}

#[test]
fn an_empty_graph_is_an_empty_picture() {
    let workflow = Workflow {
        schema: 3,
        name: "t".to_owned(),
        revision: 1,
        max_parallel: 2,
        steps: Vec::new(),
        repo_map_cmd: None,
        repo_map: Default::default(),
        env: Default::default(),
        reviewer_read_only: true,
    };
    let layout = layout(&workflow);
    assert!(layout.nodes.is_empty());
    assert!(layout.links.is_empty());
    assert_eq!(layout.width, 0.);
}

#[test]
fn a_cycle_drawn_mid_edit_still_lays_out() {
    // The editor draws a graph a person is halfway through making, so the
    // layout may not recurse forever on one `validate` would refuse.
    let mut workflow = graph(
        r#"
schema = 3
name = "t"
revision = 1
[[step]]
id = "one"
kind = "harness"
skill = "a"
depends_on = []
[[step]]
id = "two"
kind = "harness"
skill = "a"
depends_on = ["one"]
"#,
    );
    workflow.steps[0].depends_on = Some(vec!["two".to_owned()]);
    let layout = layout(&workflow);
    assert_eq!(layout.nodes.len(), 2);
    // and the step that is not above the other is reached by a loop, the
    // way an edge reaches its target, rather than by a line through boxes
    let loops: Vec<String> = layout
        .links
        .iter()
        .filter(|link| link.back)
        .map(|link| {
            format!(
                "{} <- {}",
                layout.nodes[link.to].id, layout.nodes[link.from].id
            )
        })
        .collect();
    assert_eq!(
        loops,
        vec!["one <- two".to_owned()],
        "`two` waits for `one`, which the cycle put below it"
    );
    assert!(
        lines_through_boxes(&layout).is_empty(),
        "{:?}",
        lines_through_boxes(&layout)
    );
}

#[test]
fn the_column_grows_to_the_widest_rank() {
    let forked = layout(&fork());
    let widest = 3. * NODE_W + 2. * GAP_X;
    assert_eq!(
        forked.width, widest,
        "a graph with no loop pays for no lane: the widest rank is the width"
    );
    assert_eq!(
        forked.column_width(),
        widest + 2. * DIAGRAM_PADDING,
        "the column adds the scroller's air around the picture"
    );

    let chain = layout(&diagram());
    assert!(
        forked.width > chain.width,
        "a fork is wider than the two-column diagram"
    );
    assert!(
        forked.column_width() >= 3. * NODE_W,
        "the three boxes fit the column"
    );
}

#[test]
fn loops_outside_the_picture_line_up_when_they_do_not_overlap() {
    // Both loops in the diagram pass a rank whose boxes reach the picture's
    // edge, so both take a lane outside it. Neither is busy where the other
    // is, so it is one lane.
    let layout = layout(&diagram());
    let widest = 2. * NODE_W + GAP_X;
    let lanes: Vec<f32> = layout
        .links
        .iter()
        .filter(|link| link.back)
        .map(|link| link.lane)
        .collect();
    assert_eq!(lanes.len(), 2, "the fixture's two loops");
    assert_eq!(
        lanes[0], lanes[1],
        "loops that are not busy over the same stretch share a lane, and line up"
    );
    assert_eq!(
        layout.width,
        widest + LOOP_ROOM,
        "one lane's room is charged beside the widest rank"
    );
    for lane in lanes {
        assert!(
            lane > widest,
            "a lane sits outside the widest rank: {lane} vs {widest}"
        );
        assert!(lane < layout.width, "and inside the picture");
    }
    // the turn below the last rank is room the picture reserved, so the
    // strokes stay inside it
    for link in layout.links.iter().filter(|link| link.back) {
        for (x, y) in stroke(&layout, link).points {
            assert!(
                (0. ..=layout.width).contains(&x) && (0. ..=layout.height).contains(&y),
                "the loop stays inside the picture: ({x}, {y})"
            );
        }
    }
}

#[test]
fn a_loop_takes_the_nearest_lane_inside_the_picture() {
    // The widest rank is the three siblings under the merge. A loop used to
    // run out past it whatever it passed, which put the chain's loops 400
    // points from the chain and each in a lane of its own.
    let layout = layout(&shipped());
    let right = |id: &str| layout.node(id).unwrap().x + NODE_W;
    let to_analyze = link(&layout, "approve-plan", "analyze");
    assert_eq!(
        to_analyze.lane,
        right("analyze") + LOOP_CLEAR,
        "the loop to `analyze` passes nothing wider than the chain"
    );
    // `version`'s loop climbs the gap just under `code`, a stretch the plan's
    // loop never meets, so it stays in that lane rather than taking one of its
    // own.
    let from_version = link(&layout, "version", "code");
    assert_eq!(
        from_version.lane, to_analyze.lane,
        "and the loop from `version` shares it: the two line up"
    );
    // `fmt` and the gates below it all pass the gap under `code`, where
    // `version`'s loop already runs, so each one's loop takes the next lane
    // out rather than running along its neighbour's line.
    let mut lanes = vec![from_version.lane, link(&layout, "fmt", "code").lane];
    for from in ["clippy", "test", "review"] {
        lanes.push(link(&layout, from, "code").lane);
    }
    for pair in lanes.windows(2) {
        assert_eq!(
            pair[1],
            pair[0] + LANE_STEP,
            "a lane busy over the same stretch takes the next one out: {lanes:?}"
        );
    }
    assert_eq!(
        layout.width,
        3. * NODE_W + 2. * GAP_X,
        "no lane is outside the picture, so no room is charged"
    );
    for lane in lanes.into_iter().chain([to_analyze.lane]) {
        assert!(
            lane < layout.width - LANE_MARGIN,
            "the lane is inside the picture: {}",
            lane
        );
    }
}

#[test]
fn loops_line_up_in_shared_lanes() {
    // `b`'s loop and `d`'s pass the same chain, one stretch each, so they
    // take one lane; `e`'s is busy where `d`'s is, so it takes the next.
    let layout = layout(&lined_up());
    // the chain sits in the middle of the three-wide picture
    let reach = layout.node("a").unwrap().x + NODE_W + LOOP_CLEAR;
    assert_eq!(link(&layout, "b", "a").lane, reach);
    assert_eq!(
        link(&layout, "d", "c").lane,
        reach,
        "the same lane: the loops line up"
    );
    assert_eq!(
        link(&layout, "e", "c").lane,
        reach + LANE_STEP,
        "a loop busy over the same stretch takes the next lane out"
    );
    assert_eq!(
        layout.width,
        3. * NODE_W + 2. * GAP_X,
        "and none of them leaves the picture"
    );
}

#[test]
fn a_loop_lane_never_crosses_a_node_box() {
    // The loop leaves a step that has siblings to its right: exiting at the
    // node's own middle would run through them.
    let workflow = graph(
        r#"
schema = 3
name = "loop"
revision = 1

[[step]]
id = "root"
kind = "harness"
skill = "analyze"

[[step]]
id = "left"
kind = "harness"
skill = "code"
depends_on = ["root"]

[[step]]
id = "middle"
kind = "harness"
skill = "code"
depends_on = ["root"]

[[step]]
id = "right"
kind = "harness"
skill = "review"
produces = "right.md"
depends_on = ["root"]
edges = [{ to = "left", when = "verdict_changes" }]

[[step]]
id = "join"
kind = "harness"
skill = "code"
depends_on = ["left", "middle", "right"]
"#,
    );
    let layout = layout(&workflow);
    let loops: Vec<&Link> = layout.links.iter().filter(|link| link.back).collect();
    assert_eq!(loops.len(), 1, "the fixture's one loop");
    for link in loops {
        let stroke = stroke(&layout, link);
        for node in &layout.nodes {
            let rect = (node.x, node.y, node.x + NODE_W, node.y + NODE_H);
            for segment in stroke.points.windows(2) {
                assert!(
                    !crosses_box(segment[0], segment[1], rect),
                    "the {} -> {} loop crosses step `{}`",
                    layout.nodes[link.from].id,
                    layout.nodes[link.to].id,
                    node.id
                );
            }
        }
    }
}

/// Two loops into one step are two lines, so they need two arrivals: the
/// drawer that draws one arrowhead for both is the defect ADR-0023's list
/// of edges made visible in the shipped template.
#[test]
fn two_loops_into_one_step_get_two_arrowheads() {
    let workflow = graph(
        r#"
schema = 3
name = "two-loops"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"

[[step]]
id = "review"
kind = "harness"
skill = "review"
produces = "review.md"
edges = [{ to = "code", when = "verdict_changes" }]

[[step]]
id = "test"
kind = "gate"
command = "true"
edges = [{ to = "code", when = "gate_failed" }]
"#,
    );
    let layout = layout(&workflow);
    let code = layout.node("code").expect("code");
    let loops: Vec<&Link> = layout
        .links
        .iter()
        .filter(|link| link.back && layout.nodes[link.to].id == "code")
        .collect();
    assert_eq!(loops.len(), 2, "the fixture's two loops target `code`");
    assert_ne!(
        loops[0].lane, loops[1].lane,
        "busy over the same stretch, they take lanes a step apart"
    );
    assert_eq!(
        (loops[1].lane - loops[0].lane).abs(),
        LANE_STEP,
        "and no further apart than that"
    );
    let tips: Vec<(f32, f32)> = loops
        .iter()
        .map(|link| stroke(&layout, link).arrow.0)
        .collect();
    assert_ne!(
        tips[0], tips[1],
        "each loop has its own arrowhead: {tips:?}"
    );
    for (x, y) in tips {
        assert_eq!(
            x,
            code.x + NODE_W,
            "a loop arrives on the target's right edge"
        );
        assert!(
            y > code.y && y < code.y + NODE_H,
            "and inside the box it enters: {y}"
        );
    }
}

#[test]
fn a_fork_under_a_loop_turns_below_it() {
    // `g` loops back to `d` and also forks to `h` and `i`, on its right.
    // The loop keeps the middle of its gap, as every loop does; the fork's
    // bar turns below it with a half-gap of air between, and the gap is
    // that much taller.
    //
    // The shipped template used to have this shape at `review`, which forked
    // to `clippy` while looping to `code`. Revision 3 puts the review after
    // the gates, so the shipped picture no longer draws a fork under a
    // loop; the rule is measured on the fixture that still has one.
    let layout = layout(&diagram());
    let (g, d) = (layout.node("g").unwrap(), layout.node("d").unwrap());
    let [out, back] = link(&layout, "g", "d").runs;
    for (run, under) in [(out, g), (back, d)] {
        assert_eq!(
            run,
            under.y + NODE_H + GAP_Y / 2.,
            "a loop turns in the middle of the gap"
        );
    }
    let bar = link(&layout, "g", "h").runs[0];
    assert_eq!(
        bar,
        out + GAP_Y / 2.,
        "the fork's bar is a half-gap below the loop's run"
    );
    assert_eq!(
        layout.node("h").unwrap().y,
        g.y + NODE_H + GAP_Y * 3. / 2.,
        "and the gap grew by the room between them"
    );
    assert_eq!(
        g.y,
        layout.node("f").unwrap().y + NODE_H + GAP_Y,
        "a gap the loop crosses with no run in it keeps its height"
    );
}

/// A dependency more than one rank down jumps over the boxes between the
/// two rows, so it is routed around them; a one-rank link stays the line
/// through the gap it shares with its target.
#[test]
fn a_long_forward_link_never_crosses_a_node_box() {
    let layout = layout(&skip());
    let long = link(&layout, "a", "deep");
    let drawn = stroke(&layout, long);
    for node in &layout.nodes {
        let rect = (node.x, node.y, node.x + NODE_W, node.y + NODE_H);
        for segment in drawn.points.windows(2) {
            assert!(
                !crosses_box(segment[0], segment[1], rect),
                "the a -> deep dependency crosses step `{}`",
                node.id
            );
        }
    }
    assert!(
        drawn.points.len() > 2,
        "a dependency two ranks down is routed, not a line through the boxes: {:?}",
        drawn.points
    );
    assert!(
        !link(&layout, "d", "deep").long && link(&layout, "d", "deep").lane == 0.,
        "a one-rank dependency costs neither a lane nor a routing"
    );
}

#[test]
fn a_channel_keeps_clear_of_the_boxes_it_passes() {
    // The channel between the two boxes of the rank it passes is the only
    // way through, and it is inside the picture: no room is charged.
    let layout = layout(&skip());
    let (b, d) = (layout.node("b").unwrap(), layout.node("d").unwrap());
    let lane = link(&layout, "a", "deep").lane;
    assert!(
        lane >= b.x + NODE_W + CHANNEL_CLEAR && lane <= d.x - CHANNEL_CLEAR,
        "the channel keeps a box's clearance from either side: {lane}"
    );
    assert_eq!(
        layout.width,
        2. * NODE_W + GAP_X,
        "a channel inside the picture is free"
    );

    // The shipped pipeline is a chain with one fork now, so no dependency
    // of its skips a rank and the picture has no channel to find. A skip
    // is measured on the fixtures above; this says the shipped picture is
    // the shape the rest of these tests measure.
    let pipeline = picture(&shipped());
    assert!(
        pipeline.links.iter().all(|link| !link.long),
        "every dependency in the shipped template spans one rank"
    );
}

#[test]
fn a_skipping_dependency_stays_inside_the_picture_when_there_is_room() {
    let layout = layout(&roomy());
    let long = link(&layout, "c", "deep");
    // The widest rank is the three tails below it, so a channel that has to
    // clear the target's own row still fits inside the picture.
    let widest = 3. * NODE_W + 2. * GAP_X;
    let skipped = layout
        .nodes
        .iter()
        .filter(|node| node.rank == 1)
        .map(|node| node.x + NODE_W)
        .fold(0., f32::max);
    assert!(
        long.lane > skipped,
        "the channel runs beside the boxes it skips: {} vs {skipped}",
        long.lane
    );
    assert!(
        long.lane < widest,
        "and inside the picture, so it costs no lane room: {} vs {widest}",
        long.lane
    );
    assert_eq!(
        long.lane,
        layout.node("c").unwrap().x + NODE_W / 2.,
        "on the sender's own middle, so its stem continues down"
    );
    assert_eq!(
        layout.width, widest,
        "a channel inside the picture charges nothing"
    );
    for node in &layout.nodes {
        let rect = (node.x, node.y, node.x + NODE_W, node.y + NODE_H);
        for segment in stroke(&layout, long).points.windows(2) {
            assert!(
                !crosses_box(segment[0], segment[1], rect),
                "the c -> deep dependency crosses step `{}`",
                node.id
            );
        }
    }
}

#[test]
fn a_skip_with_no_channel_takes_a_lane_on_the_nearer_side() {
    let widest = 2. * NODE_W + GAP_X;

    // The root it leaves sits right of the join, so the right side is nearer.
    let layout = layout(&boxed(false));
    let long = link(&layout, "g", "f");
    assert!(long.long, "the g -> f dependency skips two ranks");
    assert!(
        long.lane > widest,
        "its lane is outside the picture's right edge: {}",
        long.lane
    );
    assert_eq!(
        layout.width,
        widest + LOOP_ROOM,
        "charged beside the widest rank"
    );
    assert_eq!(layout.node("a").unwrap().x, 0., "the picture did not move");

    // Declared first, the same root is on the left, and so is its lane.
    let moved = picture(&boxed(true));
    let long = link(&moved, "g", "f");
    let g = moved.node("g").unwrap();
    assert!(
        long.lane < g.x,
        "its lane is outside the picture's left edge: {} vs {}",
        long.lane,
        g.x
    );
    assert_eq!(g.x, LOOP_ROOM, "the picture moved right to make the room");
    assert_eq!(moved.width, LOOP_ROOM + widest);

    for workflow in [boxed(false), boxed(true)] {
        let layout = picture(&workflow);
        assert!(
            lines_through_boxes(&layout).is_empty(),
            "{:?}",
            lines_through_boxes(&layout)
        );
        for (x, y) in stroke(&layout, link(&layout, "g", "f")).points {
            assert!(
                (0. ..=layout.width).contains(&x) && (0. ..=layout.height).contains(&y),
                "the lane stays inside the picture: ({x}, {y})"
            );
        }
    }
}

#[test]
fn two_runs_that_meet_share_no_level() {
    let layout = layout(&staggered());
    let (a_e, b_f, a_c) = (
        link(&layout, "a", "e"),
        link(&layout, "b", "f"),
        link(&layout, "a", "c"),
    );
    assert_ne!(
        a_e.runs[0], b_f.runs[0],
        "`a`'s drop to `e` is `b`'s stem's line"
    );
    assert!(
        a_e.runs[0] > b_f.runs[0],
        "`a`'s run turns under `b`'s stem, so its drop starts below `b`'s run"
    );
    assert_eq!(
        a_e.runs, a_c.runs,
        "and `a`'s fork is still one bar, not a branch off its stem"
    );
    assert_eq!(
        layout.node("c").unwrap().y,
        NODE_H + GAP_Y + TRACK_STEP,
        "the gap is a track step taller for its second level"
    );

    // The mirrored case: the line that goes left turns under the drop
    // arriving at its stem.
    let mirrored = picture(&boxed(true));
    let (g_f, a_b) = (link(&mirrored, "g", "f"), link(&mirrored, "a", "b"));
    assert_ne!(
        g_f.runs[0], a_b.runs[0],
        "`g`'s stem is where `a`'s drop to `b` lands"
    );
    assert!(g_f.runs[0] < a_b.runs[0], "`g`'s run stays above `a`'s");
}

#[test]
fn no_two_lines_read_as_one_and_none_crosses_a_box() {
    for (name, workflow) in pictures() {
        let layout = layout(&workflow);
        let through = lines_through_boxes(&layout);
        assert!(through.is_empty(), "{name}: {through:?}");
        let read = read_as_one(&layout);
        assert!(read.is_empty(), "{name}: {read:?}");
        for link in &layout.links {
            for (x, y) in stroke(&layout, link).points {
                assert!(
                    (0. ..=layout.width).contains(&x) && (0. ..=layout.height).contains(&y),
                    "{name}: {} -> {} leaves the picture at ({x}, {y})",
                    layout.nodes[link.from].id,
                    layout.nodes[link.to].id
                );
            }
        }
    }
}

#[test]
fn two_channels_through_one_rank_keep_apart() {
    let node = |index: usize, id: &str, rank: usize, x: f32| Node {
        index,
        id: id.to_owned(),
        kind: StepKind::Harness,
        per_task: false,
        enabled: true,
        x,
        y: 0.,
        rank,
    };
    let nodes = vec![
        node(0, "from", 0, 0.),
        node(1, "left", 1, 0.),
        node(2, "right", 1, 240.),
        node(3, "to", 2, 120.),
    ];
    let link = Link {
        from: 0,
        to: 3,
        trigger: None,
        back: false,
        long: true,
        lane: 0.,
        entry: 0.,
        runs: [0.; 2],
    };
    let (taken, width) = (&[][..], 2. * NODE_W + GAP_X);
    assert_eq!(
        passage(&nodes, &link, taken, width, Metrics::base()),
        Passage::Through(NODE_W + GAP_X / 2.),
        "the middle of the channel between the two boxes"
    );
    let Passage::Through(x) = passage(
        &nodes,
        &link,
        &[(1, 1, NODE_W + GAP_X / 2.)],
        width,
        Metrics::base(),
    ) else {
        panic!("a shared rank still has a channel");
    };
    assert!(
        (x - (NODE_W + GAP_X / 2.)).abs() >= LANE_STEP,
        "and it keeps a lane step from the one already taken: {x}"
    );
}

#[test]
fn a_dependency_declared_earlier_is_still_drawn_forwards() {
    // A step may be declared before the step it waits for. `placed` is in
    // rank order, so reading it by declaration index would draw this
    // dependency as a return.
    let workflow = graph(
        r#"
schema = 3
name = "out-of-order"
revision = 1

[[step]]
id = "child"
kind = "harness"
skill = "code"
depends_on = ["root"]

[[step]]
id = "root"
kind = "harness"
skill = "analyze"
depends_on = []
"#,
    );
    let layout = layout(&workflow);
    let link = link(&layout, "root", "child");
    assert!(
        !link.back,
        "a dependency is drawn forwards however the file orders the two steps"
    );
    assert!(
        layout.nodes[link.from].y < layout.nodes[link.to].y,
        "and the step that waits sits below the one it waits for"
    );
}

#[test]
fn two_steps_centred_on_the_same_parents_do_not_overlap() {
    // Both joins are centred between `a` and `c`, between `b` and `d`.
    let workflow = graph(
        r#"
schema = 3
name = "interleaved"
revision = 1

[[step]]
id = "a"
kind = "harness"
skill = "analyze"
depends_on = []

[[step]]
id = "b"
kind = "harness"
skill = "analyze"
depends_on = []

[[step]]
id = "c"
kind = "harness"
skill = "analyze"
depends_on = []

[[step]]
id = "d"
kind = "harness"
skill = "analyze"
depends_on = []

[[step]]
id = "wide"
kind = "harness"
skill = "code"
depends_on = ["a", "d"]

[[step]]
id = "narrow"
kind = "harness"
skill = "code"
depends_on = ["b", "c"]
"#,
    );
    let layout = layout(&workflow);
    for row in layout.nodes.chunk_by(|left, right| left.rank == right.rank) {
        for pair in row.windows(2) {
            assert!(
                pair[1].x >= pair[0].x + NODE_W + GAP_X,
                "`{}` and `{}` are a gap apart",
                pair[0].id,
                pair[1].id
            );
        }
    }
    assert!(
        read_as_one(&layout).is_empty(),
        "{:?}",
        read_as_one(&layout)
    );
}

#[test]
fn an_implied_dependency_is_not_drawn() {
    // `depends_on` omitted means "every step above", so a chain names its
    // transitive closure. The picture draws the covering relation instead:
    // three steps, two lines.
    let workflow = graph(
        r#"
schema = 3
name = "implied"
revision = 1

[[step]]
id = "a"
kind = "harness"
skill = "analyze"

[[step]]
id = "b"
kind = "harness"
skill = "code"

[[step]]
id = "c"
kind = "harness"
skill = "review"
"#,
    );
    let layout = layout(&workflow);
    let drawn: Vec<String> = layout
        .links
        .iter()
        .map(|link| {
            format!(
                "{}->{}",
                layout.nodes[link.from].id, layout.nodes[link.to].id
            )
        })
        .collect();
    assert_eq!(
        drawn,
        vec!["a->b", "b->c"],
        "the chain is drawn as a chain, top to bottom, not as its closure"
    );
    assert_eq!(
        workflow.dependencies(&workflow.steps[2]).len(),
        2,
        "while the scheduler still waits for both steps above it"
    );
}

#[test]
fn every_length_scales_with_the_text_size() {
    let workflow = diagram();
    let base = layout(&workflow);
    let larger = layout_at(&workflow, Metrics::at(1.25));
    for (drawn, design) in [
        (larger.metrics().node_w, NODE_W),
        (larger.metrics().node_h, NODE_H),
        (larger.metrics().gap_x, GAP_X),
        (larger.metrics().gap_y, GAP_Y),
        (larger.metrics().lane_step, LANE_STEP),
        (larger.metrics().track_step, TRACK_STEP),
        (larger.metrics().channel_clear, CHANNEL_CLEAR),
        (larger.metrics().stroke_width, STROKE_WIDTH),
        (larger.metrics().arrow_length, ARROW_LENGTH),
    ] {
        assert!(
            (drawn - design * 1.25).abs() < 1e-3,
            "{drawn} is the design's {design} at the live text size"
        );
    }
    assert_eq!(
        Metrics::base(),
        Metrics::at(1.),
        "the design's own size is factor 1"
    );

    // the picture is the design's own picture, that much bigger: the same
    // nodes in the same places, the lane room included
    assert!((larger.width - base.width * 1.25).abs() < 0.5);
    assert!((larger.height - base.height * 1.25).abs() < 0.5);
    for (small, big) in base.nodes.iter().zip(&larger.nodes) {
        assert!((big.x - small.x * 1.25).abs() < 0.5);
        assert!((big.y - small.y * 1.25).abs() < 0.5);
    }
    for (small, big) in base.links.iter().zip(&larger.links) {
        assert!((big.lane - small.lane * 1.25).abs() < 0.5);
        for (low, high) in small.runs.iter().zip(big.runs) {
            assert!((high - low * 1.25).abs() < 0.5);
        }
    }

    // and a stroke is drawn at the picture's scale, not the design's
    let loop_link = larger
        .links
        .iter()
        .find(|link| link.back)
        .expect("the fixture's loop");
    let drawn = stroke(&larger, loop_link);
    let from = &larger.nodes[loop_link.from];
    assert_eq!(
        drawn.points.first().copied(),
        Some((
            from.x + larger.metrics().node_w,
            from.y + larger.metrics().node_h / 2.
        )),
        "the loop leaves the sender's right edge at the picture's own size"
    );
}

/// A node's second line is one word plus, at most, one short marker: the
/// sentence the editor's list uses cannot fit a 168-wide box.
#[test]
fn a_node_says_its_kind_and_one_marker() {
    let node = |kind: StepKind, per_task: bool, enabled: bool| Node {
        index: 0,
        id: "step".to_owned(),
        kind,
        per_task,
        enabled,
        x: 0.,
        y: 0.,
        rank: 0,
    };
    assert_eq!(node(StepKind::Harness, false, true).meta(), "harness");
    assert_eq!(node(StepKind::Gate, false, true).meta(), "gate");
    assert_eq!(node(StepKind::Question, false, true).meta(), "question");
    assert_eq!(node(StepKind::Merge, true, true).meta(), "merge · per task");
    assert_eq!(node(StepKind::Cleanup, false, true).meta(), "cleanup");
    assert_eq!(
        node(StepKind::Harness, true, true).meta(),
        "harness · per task"
    );
    assert_eq!(
        node(StepKind::Harness, true, false).meta(),
        "harness · off",
        "a disabled step never runs, so its cadence is not the point"
    );
}

#[test]
fn a_node_label_fits_the_box_it_is_drawn_in() {
    // At the diagram's 12-point micro step the family's UI face fits about
    // twenty characters in the 148 points a node's padding leaves. The
    // compact vocabulary is checked against that ceiling rather than
    // against an ellipsis.
    let widest_char = 7.;
    let room = NODE_W - 2. * NODE_PADDING;
    for kind in [
        StepKind::Harness,
        StepKind::Gate,
        StepKind::Question,
        StepKind::Merge,
        StepKind::Cleanup,
    ] {
        for per_task in [false, true] {
            for enabled in [false, true] {
                let node = Node {
                    index: 0,
                    id: "step".to_owned(),
                    kind,
                    per_task,
                    enabled,
                    x: 0.,
                    y: 0.,
                    rank: 0,
                };
                let label = node.meta();
                let estimated = label.chars().count() as f32 * widest_char;
                assert!(
                    estimated <= room,
                    "`{label}` needs {estimated} points of a {room}-point line"
                );
                assert!(
                    label.chars().count() <= 20,
                    "`{label}` is longer than the vocabulary allows"
                );
            }
        }
    }
}

/// Whether any line of the picture passes through a box's *inside*:
/// touching a border is what a link into a node does, and is not a
/// crossing.
fn lines_through_boxes(layout: &Layout) -> Vec<String> {
    let m = layout.metrics;
    let mut out = Vec::new();
    for link in &layout.links {
        let points = stroke(layout, link).points;
        for node in &layout.nodes {
            let rect = (node.x, node.y, node.x + m.node_w, node.y + m.node_h);
            if points
                .windows(2)
                .any(|segment| crosses_box(segment[0], segment[1], rect))
            {
                out.push(format!(
                    "{} -> {} crosses `{}`",
                    layout.nodes[link.from].id, layout.nodes[link.to].id, node.id
                ));
            }
        }
    }
    out
}

const HAIR: f32 = 0.01;

/// A point's coordinate along an axis: `0` is x, `1` is y.
fn at(point: (f32, f32), axis: usize) -> f32 {
    if axis == 0 { point.0 } else { point.1 }
}

/// Whether two segments run along one line and share more than a point of
/// it.
fn along(a: [(f32, f32); 2], b: [(f32, f32); 2]) -> bool {
    [(0, 1), (1, 0)].into_iter().any(|(fixed, run)| {
        let same_line = [a[0], a[1], b[0], b[1]]
            .iter()
            .all(|point| (at(*point, fixed) - at(a[0], fixed)).abs() < HAIR);
        let ends = |segment: [(f32, f32); 2]| {
            at(segment[0], run).min(at(segment[1], run))
                ..at(segment[0], run).max(at(segment[1], run))
        };
        let (a, b) = (ends(a), ends(b));
        same_line && a.start.min(b.end) - a.end.max(b.start) > HAIR
    })
}

/// Whether a point lies in a segment's inside: on it, and clear of both
/// its ends.
fn within(point: (f32, f32), segment: [(f32, f32); 2]) -> bool {
    let vertical = (segment[0].0 - segment[1].0).abs() < HAIR;
    let horizontal = (segment[0].1 - segment[1].1).abs() < HAIR;
    let (fixed, run) = match (vertical, horizontal) {
        (true, _) => (0, 1),
        (false, true) => (1, 0),
        _ => return false,
    };
    let low = at(segment[0], run).min(at(segment[1], run));
    let high = at(segment[0], run).max(at(segment[1], run));
    (at(point, fixed) - at(segment[0], fixed)).abs() < HAIR
        && low + HAIR < at(point, run)
        && at(point, run) < high - HAIR
}

/// The pairs of lines that share no step and could still be read as one:
/// a corner of either lying on the other, or a stretch of one running
/// along the other. Two lines crossing in mid-stroke are not among them —
/// that reads as two lines — and neither is anything at a step they both
/// touch: a fork shares its stem, and a join may share a bar.
fn read_as_one(layout: &Layout) -> Vec<String> {
    let mut out = Vec::new();
    for (number, link) in layout.links.iter().enumerate() {
        let mine = stroke(layout, link).points;
        for other in layout.links.iter().skip(number + 1) {
            let shared = [link.from, link.to]
                .iter()
                .any(|step| [other.from, other.to].contains(step));
            if shared {
                continue;
            }
            let theirs = stroke(layout, other).points;
            let met = mine.windows(2).any(|mine| {
                let mine = [mine[0], mine[1]];
                theirs.windows(2).any(|theirs| {
                    let theirs = [theirs[0], theirs[1]];
                    along(mine, theirs)
                        || within(mine[0], theirs)
                        || within(mine[1], theirs)
                        || within(theirs[0], mine)
                        || within(theirs[1], mine)
                })
            });
            if met {
                out.push(format!(
                    "{} -> {} meets {} -> {}",
                    layout.nodes[link.from].id,
                    layout.nodes[link.to].id,
                    layout.nodes[other.from].id,
                    layout.nodes[other.to].id
                ));
            }
        }
    }
    out
}

/// Whether a segment passes through a box's *inside*: touching a border is
/// what a link into a node does, and is not a crossing.
fn crosses_box(
    from: (f32, f32),
    to: (f32, f32),
    (left, top, right, bottom): (f32, f32, f32, f32),
) -> bool {
    // Liang–Barsky against the box shrunk by a hair, so a line that only
    // runs along an edge is not counted.
    let inset = 0.01;
    let (left, top, right, bottom) = (left + inset, top + inset, right - inset, bottom - inset);
    let (x0, y0) = from;
    let (dx, dy) = (to.0 - x0, to.1 - y0);
    let mut start = 0.0f32;
    let mut end = 1.0f32;
    for (p, q) in [
        (-dx, x0 - left),
        (dx, right - x0),
        (-dy, y0 - top),
        (dy, bottom - y0),
    ] {
        if p.abs() < f32::EPSILON {
            if q < 0. {
                return false;
            }
            continue;
        }
        let at = q / p;
        if p < 0. {
            if at > end {
                return false;
            }
            start = start.max(at);
        } else {
            if at < start {
                return false;
            }
            end = end.min(at);
        }
    }
    start < end
}
