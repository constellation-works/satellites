//! The root and execution module expose the same origin types.

#[test]
fn origin_paths_remain_interchangeable() {
    let surface: cw_app::exec::Surface = cw_app::Surface::CLI;
    let origin: cw_app::Origin = cw_app::exec::Origin::new(surface, Some("actor".into()));
    let other: cw_app::exec::Origin =
        cw_app::Origin::new(cw_app::exec::Surface::CLI, Some("actor".into()));
    assert_eq!(origin, other);
    assert_eq!(origin.surface(), cw_app::Surface::CLI);
    assert_eq!(origin.actor(), Some("actor"));
}
