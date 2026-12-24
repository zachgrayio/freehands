//! SVG previews run synchronously on the decode worker. Dropping its task
//! would not cancel resvg, so limit expansion and filter work up front.
use image::{DynamicImage, RgbaImage};
use ratatui::layout::Size;
use resvg::{
    tiny_skia,
    usvg::{self, roxmltree},
};
use std::{collections::HashMap, sync::LazyLock};

const MAX_DEPTH: u32 = 64;

fn document(source: &str) -> Option<roxmltree::Document<'_>> {
    let xml = roxmltree::Document::parse_with_options(
        source,
        roxmltree::ParsingOptions {
            nodes_limit: 32_768,
            ..Default::default()
        },
    )
    .ok()?;
    let mut ids = HashMap::new();
    for node in xml.descendants() {
        // Their cost per pixel depends on the octave or kernel count.
        if matches!(node.tag_name().name(), "feTurbulence" | "feConvolveMatrix") {
            return None;
        }
        if let Some(id) = node.attribute("id") {
            ids.entry(id).or_insert(node);
        }
    }
    // Charge referenced XML on every expansion, including repeated paths
    // and nested <use>s. Bound this walk itself before usvg clones nodes.
    let mut remaining = 2 * 1024 * 1024_usize;
    let mut pending = vec![(xml.root_element(), 0)];
    while let Some((root, depth)) = pending.pop() {
        if depth > MAX_DEPTH {
            return None;
        }
        for node in root.descendants().filter(|n| n.has_tag_name("use")) {
            for href in node.attributes().filter(|a| a.name() == "href") {
                if let Some(id) = href.value().trim().strip_prefix('#')
                    && let Some(&target) = ids.get(id)
                {
                    remaining = remaining.checked_sub(target.range().len())?;
                    pending.push((target, depth + 1));
                }
            }
        }
    }
    Some(xml)
}

// A single filter definition can be applied to many different layers. Count
// the projected pixel passes, not just the number of filters in <defs>.
fn filter_cost(group: &usvg::Group, scale: f32) -> f32 {
    let mut cost = 0.;
    if !group.filters().is_empty()
        && let Some(bounds) = group.abs_layer_bounding_box()
    {
        let pixels = (bounds.width() * scale).ceil() * (bounds.height() * scale).ceil();
        for filter in group.filters() {
            cost += pixels * filter.nodes().len() as f32;
        }
    }
    for node in group.children() {
        if let usvg::Node::Group(child) = node {
            cost += filter_cost(child, scale);
        }
    }
    cost
}

pub(super) fn render_view(
    source: &str,
    size: Size,
    view: Option<super::ImageView>,
) -> Option<(DynamicImage, super::ViewMetrics)> {
    static FONTS: LazyLock<usvg::FontdbResolver> = LazyLock::new(usvg::FontdbResolver::system);
    let resolvers = usvg::Resolvers {
        font: &*FONTS,
        // An SVG must not pull in other files, nested documents or URLs.
        image_href: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _, _| None),
            resolve_string: Box::new(|_, _, _| None),
        },
    };
    let xml = document(source)?;
    let options = usvg::Options {
        max_depth: MAX_DEPTH,
        ..Default::default()
    };
    let tree = usvg::Tree::from_xmltree(&xml, &options, &resolvers).ok()?;
    let plan = super::decode::plan(
        f64::from(tree.size().width()),
        f64::from(tree.size().height()),
        size,
        view,
    )?;
    let scale =
        (plan.virt_w as f32 / tree.size().width()).max(plan.virt_h as f32 / tree.size().height());
    if !scale.is_finite()
        || (!tree.filters().is_empty() && filter_cost(tree.root(), scale) > 8_000_000.)
    {
        return None;
    }
    let mut pixels = tiny_skia::Pixmap::new(plan.out_w, plan.out_h)?;
    pixels.fill(tiny_skia::Color::WHITE);
    // Map the SVG viewport onto the rounded pixel rectangle exactly.
    // A fractional last row would blend its background with the matte.
    let transform = tiny_skia::Transform::from_scale(
        plan.virt_w as f32 / tree.size().width(),
        plan.virt_h as f32 / tree.size().height(),
    )
    .post_translate(-(plan.top_left_x as f32), -(plan.top_left_y as f32));
    resvg::render(&tree, transform, &mut pixels.as_mut());
    Some((
        RgbaImage::from_raw(plan.out_w, plan.out_h, pixels.take())?.into(),
        plan.metrics,
    ))
}

#[cfg(test)]
pub(super) fn render(source: &str, size: Size) -> Option<DynamicImage> {
    render_view(source, size, None).map(|(img, _)| img)
}

#[test]
fn svg_background_fills_the_last_physical_pixel() {
    let source = r##"<svg xmlns="http://www.w3.org/2000/svg" width="1080" height="340"><rect width="1080" height="340" fill="#17162b"/></svg>"##;
    let image = render(source, Size::new(1181, 945))
        .expect("SVG")
        .into_rgba8();
    assert_eq!(image.dimensions(), (1181, 372));
    assert_eq!(image.get_pixel(20, 371).0, [23, 22, 43, 255]);
}

#[test]
fn preview_budget_counts_references_and_repeated_filters() {
    let uses = |count| {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg"><defs><path id="p" d="{}"/><g id="g"><use href="#p"/></g></defs>{}</svg>"##,
            "M0 0 ".repeat(1024),
            r##"<use href="#g"/>"##.repeat(count)
        )
    };
    assert!(document(&uses(1)).is_some());
    assert!(document(&uses(512)).is_none());
    let blurred = |count| {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><defs><filter id="b"><feGaussianBlur stdDeviation="1"/></filter></defs>{}</svg>"##,
            r##"<rect width="100" height="100" filter="url(#b)"/>"##.repeat(count)
        )
    };
    assert!(render(&blurred(1), Size::new(100, 100)).is_some());
    assert!(render(&blurred(12), Size::new(1000, 1000)).is_none());
}
