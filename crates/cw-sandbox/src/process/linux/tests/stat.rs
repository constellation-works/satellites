//! The reading of a `/proc/<pid>/stat` line.

use crate::process::linux::parse_stat;

#[test]
fn a_command_name_holding_spaces_parentheses_and_a_newline_is_one_field() {
    // The fields after the name: state, parent, seventeen others, start time.
    let others = "0 ".repeat(17);
    let line = format!("12 (a b) S 1) (\nc) R 7 {others}999 0 0\n");

    let stat = parse_stat(&line).expect("a whole line");

    assert_eq!((stat.state, stat.parent, stat.start), ('R', 7, 999));
}
