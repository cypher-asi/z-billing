use super::*;

#[test]
fn seed_constants_are_valid_and_consistent() {
    let state = CatalogState::seeded().unwrap();
    for product in state.products.values() {
        assert!(
            state.projects.contains_key(product.project.as_str()),
            "{}",
            product.slug
        );
        assert!(
            state
                .product_types
                .contains_key(product.product_type.as_str()),
            "{}",
            product.slug
        );
    }
    for link in state.links.values() {
        assert!(
            state.products.contains_key(link.product.as_str()),
            "{}",
            link.key
        );
    }
    assert_eq!(state.links.len(), SEED_LINKS.len());
}

#[test]
fn link_sources_round_trip_their_stored_names() {
    let mut names: Vec<_> = LinkSource::ALL.iter().map(|s| s.as_str()).collect();
    for source in LinkSource::ALL {
        assert_eq!(LinkSource::parse(source.as_str()), Some(source));
        assert_eq!(wire_name(&source).as_deref(), Some(source.as_str()));
    }
    let listed = names.clone();
    names.sort_unstable();
    assert_eq!(names, listed, "ALL is in stored-name order");
    assert_eq!(LinkSource::parse("invoice"), None);
}
