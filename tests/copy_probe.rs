//! Headless probe for the copy module: the one plural rule, the list-head
//! sentence in its zero state, and the lane words that come from the store's
//! `Column` through the UI's single accessor.

use warp_flow::store::Column;
use warp_flow::ui::copy;

#[test]
fn plural_keeps_the_singular_and_plural_forms() {
    assert_eq!(copy::plural(0, "run"), "0 runs");
    assert_eq!(copy::plural(1, "run"), "1 run");
    assert_eq!(copy::plural(2, "task"), "2 tasks");
}

#[test]
fn count_word_keeps_the_singular_and_plural_forms() {
    assert_eq!(copy::count_word(1, "file"), "1 file");
    assert_eq!(copy::count_word(3, "file"), "3 files");
}

#[test]
fn runs_summary_lives_at_zero_and_keeps_its_words() {
    assert_eq!(
        copy::runs_summary(0, 0, 0),
        "0 of 0 need attention · 0 runs · 0 dirty"
    );
    assert_eq!(
        copy::runs_summary(2, 7, 2),
        "2 of 7 need attention · 7 runs · 2 dirty"
    );
    assert_eq!(
        copy::runs_summary(1, 1, 0),
        "1 of 1 need attention · 1 run · 0 dirty"
    );
}

#[test]
fn every_lane_label_and_word_comes_from_the_store_column() {
    for column in Column::ALL {
        assert_eq!(copy::lane_label(column), column.label());
        assert_eq!(copy::lane_word(column), column.state_word());
    }
}

#[test]
fn attention_phrase_is_the_approved_term() {
    assert_eq!(copy::NEED_ATTENTION, "need attention");
}
