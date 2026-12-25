use super::*;
use crate::ui::{
    chat::{Input, feed::viewer},
    host::{Graphics, ImageTarget},
};
use std::fs;

async fn loaded(ui: &mut Ui) {
    tokio::time::timeout(Duration::from_secs(5), viewer::loaded(&mut ui.viewer))
        .await
        .expect("viewer job");
}

#[tokio::test]
async fn viewer_links_scroll_follow_relative_paths_and_escape_during_a_turn() {
    let dir = tempfile::tempdir().expect("workspace");
    fs::create_dir(dir.path().join("docs")).expect("docs");
    fs::write(
        dir.path().join("docs/my guide.md"),
        format!(
            "# Heading\n\n[Next](next.md)\n\n{}Last line",
            "Text\n\n".repeat(40)
        ),
    )
    .expect("guide");
    fs::write(dir.path().join("docs/next.md"), "**Next page**").expect("page");
    let mut ui = Ui::default();
    ui.feed.configure_images(None, dir.path(), true);
    ui.prompt.set("unsent draft");
    ui.feed.markdown("See [Guide](docs/my%20guide.md#heading)");
    let chat = snapshot(&mut ui, 64, 20);
    click(&mut ui, &chat, "Guide");
    loaded(&mut ui).await;
    let s = snapshot(&mut ui, 64, 20);
    assert!(s.contains("Heading") && !s.contains("# Heading") && !s.contains("Last line"));
    assert!(s.contains("Esc close") && !s.contains("unsent draft"));
    key(&mut ui, KeyCode::End);
    assert!(snapshot(&mut ui, 64, 20).contains("Last line"));
    key(&mut ui, KeyCode::Home);
    let s = snapshot(&mut ui, 64, 20);
    click(&mut ui, &s, "Next");
    loaded(&mut ui).await;
    let s = snapshot(&mut ui, 64, 20);
    assert!(s.contains("Next page") && !s.contains("**"));
    ui.feed.line("background update");
    let esc = InputEvent::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(matches!(ui.handle(esc, false), Input::None));
    let s = snapshot(&mut ui, 64, 20);
    assert!(ui.viewer.is_none() && s.contains("unsent draft") && s.contains("background update"));
}

#[tokio::test]
async fn viewer_links_fit_local_image_and_keep_drag_copy() {
    let dir = tempfile::tempdir().expect("workspace");
    image::RgbImage::from_pixel(300, 600, image::Rgb([255, 0, 0]))
        .save(dir.path().join("chart.png"))
        .expect("write PNG");
    let mut ui = Ui::default();
    ui.feed.configure_images(
        Some(ImageTarget::Console(
            ratatui_image::picker::Picker::halfblocks(),
        )),
        dir.path(),
        true,
    );
    ui.feed.markdown("[Chart](chart.png)");
    let s = snapshot(&mut ui, 50, 16);
    mouse(&mut ui, MouseEventKind::Down(Left), 4, 1);
    mouse(&mut ui, MouseEventKind::Drag(Left), 8, 1);
    mouse(&mut ui, MouseEventKind::Up(Left), 8, 1);
    snapshot(&mut ui, 50, 16);
    assert!(ui.viewer.is_none());
    assert_eq!(ui.interaction.selection.clipboard, "Chart");
    click(&mut ui, &s, "Chart");
    assert!(snapshot(&mut ui, 50, 16).contains("Loading image"));
    loaded(&mut ui).await;
    let mut term = Terminal::new(TestBackend::new(50, 16)).expect("terminal");
    let mut f = term.get_frame();
    ui.render(&mut f, None);
    ui.viewer.as_mut().expect("viewer").feed.paint_images(
        &mut f,
        ui.theme.palette(),
        &mut Graphics::default(),
    );
    assert_eq!(f.buffer_mut()[(25, 8)].bg, Color::Rgb(255, 0, 0));
    assert_ne!(f.buffer_mut()[(25, 15)].bg, Color::Rgb(255, 0, 0));
    key(&mut ui, KeyCode::Esc);
    assert!(ui.viewer.is_none());
}

#[test]
fn viewer_links_reject_non_web_schemes_and_escaping_paths() {
    let dir = tempfile::tempdir().expect("workspace");
    let mut ui = Ui::default();
    ui.feed.configure_images(None, dir.path(), false);
    ui.open_link("secret.md".into());
    assert!(ui.viewer.is_none());
    ui.feed.configure_images(None, dir.path(), true);
    for path in [
        "../outside.md",
        "%2e%2e/outside.md",
        "//host/net.png",
        "file:///tmp/a.md",
        "javascript:alert(1)",
        "data:text/plain,test",
    ] {
        ui.open_link(path.into());
        assert!(ui.viewer.is_none(), "{path}");
    }
}

#[tokio::test]
async fn project_links_arrive_after_replay_and_open_highlighted_source() {
    let dir = tempfile::tempdir().expect("workspace");
    fs::create_dir(dir.path().join("src")).expect("src");
    fs::write(
        dir.path().join("src/unique.rs"),
        "pub fn answer() -> u32 {\n\t42\n}\n",
    )
    .expect("source file");
    let mut ui = Ui::default();
    ui.feed.configure_images(None, dir.path(), true);
    ui.feed.markdown("Read `unique.rs` first.");
    let before = snapshot(&mut ui, 60, 16);
    click(&mut ui, &before, "unique.rs");
    assert!(ui.viewer.is_none());
    ui.prompt.files = ui
        .file_index
        .changed(dir.path(), false)
        .await
        .expect("index");
    let after = snapshot(&mut ui, 60, 16);
    assert_eq!(before, after, "detection never changes the message text");
    click(&mut ui, &after, "unique.rs");
    loaded(&mut ui).await;
    let mut term = Terminal::new(TestBackend::new(60, 16)).expect("terminal");
    term.draw(|f| ui.render(f, None)).expect("paint");
    let frame = term.backend().buffer();
    let row = |n: usize| {
        frame.content[n * 60..(n + 1) * 60]
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>()
    };
    assert!(row(0).contains("unique.rs"));
    assert!(row(1).contains("1  pub fn answer()"));
    assert!(row(2).contains("2      42"));
    assert_ne!(
        frame[(6, 1)].fg,
        frame[(13, 1)].fg,
        "Rust keyword and function name have different syntax roles"
    );
    key(&mut ui, KeyCode::Esc);
    assert!(ui.viewer.is_none());
}

#[test]
fn project_links_resolve_precise_paths_and_ignore_ambiguous_or_unknown_names() {
    use crate::ui::chat::prompt::Files;
    let root = std::path::Path::new(if cfg!(windows) {
        r"C:\work tree"
    } else {
        "/work tree"
    });
    let mut ui = Ui::default();
    ui.feed.configure_images(None, root, true);
    ui.prompt.files = Files::new(
        root,
        vec![
            "a/lib.rs".into(),
            "b/lib.rs".into(),
            "src/main.rs".into(),
            "src/with spaces.rs".into(),
        ],
    )
    .into();
    let absolute = root.join("a/lib.rs");
    ui.feed
        .line("lib.rs (a/lib.rs), ./b/lib.rs:10:3 missing.rs");
    ui.feed.line(format!("See '{}' now", absolute.display()));
    ui.feed.line("outside/main.rs ../main.rs /tmp/main.rs");
    ui.feed.line(r"@src\main.rs:10");
    ui.feed.markdown("`src/with spaces.rs` [main.rs](guide.md)");
    snapshot(&mut ui, 120, 24);
    let at = |x, y| ui.feed.link_at(Position::new(x, y), ui.theme.palette());
    assert_eq!(at(4, 0), None);
    assert_eq!(at(13, 0), Some("a/lib.rs"));
    assert_eq!(at(26, 0), Some("b/lib.rs"));
    assert_eq!(at(40, 0), None);
    assert_eq!(at(8, 1), None, "opening quote is not a link");
    assert_eq!(at(10, 1), Some("a/lib.rs"));
    for x in [14, 26, 38] {
        assert_eq!(at(x, 2), None);
    }
    assert_eq!(at(11, 3), Some("src/main.rs"));
    assert_eq!(at(12, 5), Some("src/with spaces.rs"));
    assert_eq!(at(28, 5), Some("guide.md"));
    ui.feed.image_workspace(root, false);
    snapshot(&mut ui, 120, 24);
    assert_eq!(
        ui.feed.link_at(Position::new(13, 0), ui.theme.palette()),
        None
    );
}

#[tokio::test]
async fn markdown_starting_with_empty_alt_image_opens_as_document_not_fullscreen_image() {
    let dir = tempfile::tempdir().expect("workspace");
    fs::create_dir(dir.path().join("docs")).expect("docs");
    image::RgbImage::from_pixel(64, 32, image::Rgb([0, 128, 255]))
        .save(dir.path().join("banner.png"))
        .expect("banner");
    fs::write(
        dir.path().join("docs/guide.md"),
        "![](../banner.png)\n\n# Guide Title\n\nBody paragraph below banner.",
    )
    .expect("guide");
    let mut ui = Ui::default();
    ui.feed.configure_images(
        Some(ImageTarget::Console(
            ratatui_image::picker::Picker::halfblocks(),
        )),
        dir.path(),
        true,
    );
    ui.open_link("docs/guide.md".into());
    loaded(&mut ui).await;
    let s = snapshot(&mut ui, 64, 20);
    assert!(
        s.contains("Guide Title") && s.contains("Body paragraph below banner."),
        "{s}"
    );
    assert!(s.contains("↑↓ scroll"), "expected document viewer: {s}");
    assert!(
        !s.contains('│'),
        "document viewer should not draw chat rails: {s}"
    );
}

#[tokio::test]
async fn viewer_resolves_percent_encoded_absolute_paths_and_forwards_ctrl_q() {
    let dir = tempfile::tempdir().expect("workspace");
    fs::create_dir(dir.path().join("docs")).expect("docs");
    let file = dir.path().join("docs/my guide.md");
    fs::write(&file, "# Spaced Heading").expect("guide");
    let encoded = file.to_string_lossy().replace(' ', "%20");
    let mut ui = Ui::default();
    ui.feed.configure_images(None, dir.path(), true);
    ui.open_link(format!("{encoded}#top"));
    loaded(&mut ui).await;
    let s = snapshot(&mut ui, 64, 12);
    assert!(s.contains("Spaced Heading"), "{s}");
    let quit = InputEvent::Key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
    assert!(matches!(ui.handle(quit, true), Input::Quit));
    assert!(ui.viewer.is_none());
}

#[test]
fn project_links_skip_extensionless_prose_code_blocks_and_apostrophes() {
    use crate::ui::chat::prompt::Files;
    let root = std::path::Path::new(if cfg!(windows) {
        r"C:\work tree"
    } else {
        "/work tree"
    });
    let mut ui = Ui::default();
    ui.feed.configure_images(None, root, true);
    ui.prompt.files = Files::new(
        root,
        vec![
            "LICENSE".into(),
            "src/unique.rs".into(),
            "src/main.rs".into(),
        ],
    )
    .into();
    ui.feed
        .line("Under the MIT license, don't assume it's a file; see @LICENSE and ./LICENSE");
    ui.feed
        .markdown("Inline `LICENSE` vs `license`.\n\n```rust\nlet license = \"unique.rs\";\n```");
    let screen = snapshot(&mut ui, 120, 24);
    let lines: Vec<&str> = screen.lines().collect();
    let col_of = |row: usize, needle: &str| {
        let idx = lines[row].find(needle).unwrap_or_else(|| {
            panic!("missing {needle:?} in row {row}: {:?}", lines[row]);
        });
        lines[row][..idx].chars().count() as u16
    };
    let find = |row: usize, needle: &str| {
        ui.feed.link_at(
            Position::new(col_of(row, needle), row as u16),
            ui.theme.palette(),
        )
    };
    assert_eq!(find(0, "license"), None);
    assert_eq!(find(0, "don't"), None);
    assert_eq!(find(0, "@LICENSE"), None, "'@' prefix itself is not linked");
    let at_lic = col_of(0, "@LICENSE") + 1;
    assert_eq!(
        ui.feed
            .link_at(Position::new(at_lic, 0), ui.theme.palette()),
        Some("LICENSE")
    );
    assert_eq!(find(0, "./LICENSE"), Some("LICENSE"));
    let inline_row = lines
        .iter()
        .position(|l| l.contains("Inline LICENSE"))
        .expect("inline row");
    assert_eq!(find(inline_row, "LICENSE"), Some("LICENSE"));
    assert_eq!(find(inline_row, "license"), None);
    let code_row = lines
        .iter()
        .position(|l| l.contains("let license"))
        .expect("code row");
    assert_eq!(find(code_row, "unique.rs"), None);
}

#[tokio::test]
async fn image_viewer_fills_viewport_zooms_and_pans() {
    let dir = tempfile::tempdir().expect("workspace");
    // Left half red, right half blue (200x100) so panning reveals each side.
    let img = image::RgbImage::from_fn(200, 100, |x, _| {
        if x < 100 {
            image::Rgb([255, 0, 0])
        } else {
            image::Rgb([0, 0, 255])
        }
    });
    img.save(dir.path().join("split.png")).expect("write PNG");
    let mut ui = Ui::default();
    ui.feed.configure_images(
        Some(ImageTarget::Console(
            ratatui_image::picker::Picker::halfblocks(),
        )),
        dir.path(),
        true,
    );
    ui.open_link("split.png".into());
    // Body is 60x14 cells = 600x280 px with 10x20 halfblock cells.
    // Default Fit scales 200x100 UP to 560x280 (280%).
    snapshot(&mut ui, 60, 16);
    loaded(&mut ui).await;
    let paint = |ui: &mut Ui| {
        let mut term = Terminal::new(TestBackend::new(60, 16)).expect("terminal");
        let mut f = term.get_frame();
        ui.render(&mut f, None);
        ui.viewer.as_mut().expect("viewer").feed.paint_images(
            &mut f,
            ui.theme.palette(),
            &mut Graphics::default(),
        );
        f.buffer_mut().clone()
    };
    let fit = paint(&mut ui);
    let title: String = (0..60).map(|x| fit[(x, 0)].symbol()).collect();
    assert!(title.contains("Fit 280%"), "expected upscaled fit: {title}");
    // Left side red, right side blue across the filled pane.
    assert_eq!(fit[(10, 8)].bg, Color::Rgb(255, 0, 0));
    assert_eq!(fit[(50, 8)].bg, Color::Rgb(0, 0, 255));

    // Press '1' for 100% native pixels (200x100 = 20x5 cells, centered).
    key(&mut ui, KeyCode::Char('1'));
    snapshot(&mut ui, 60, 16);
    loaded(&mut ui).await;
    let native = paint(&mut ui);
    let title: String = (0..60).map(|x| native[(x, 0)].symbol()).collect();
    assert!(title.contains("100%"), "{title}");
    // Outer cells are now background, not image.
    assert_ne!(native[(10, 8)].bg, Color::Rgb(255, 0, 0));
    assert_eq!(native[(25, 8)].bg, Color::Rgb(255, 0, 0));
    assert_eq!(native[(35, 8)].bg, Color::Rgb(0, 0, 255));

    // Zoom to 400% (800x400 > 600x280 viewport) and pan left into red, then right into blue.
    for _ in 0..7 {
        key(&mut ui, KeyCode::Char('+'));
    }
    snapshot(&mut ui, 60, 16);
    loaded(&mut ui).await;
    let zoomed = paint(&mut ui);
    let title: String = (0..60).map(|x| zoomed[(x, 0)].symbol()).collect();
    assert!(title.contains("400%"), "{title}");

    for _ in 0..4 {
        key(&mut ui, KeyCode::Left);
    }
    snapshot(&mut ui, 60, 16);
    loaded(&mut ui).await;
    let left_pan = paint(&mut ui);
    // Center cell (30, 8) moved into the red left half!
    assert_eq!(left_pan[(30, 8)].bg, Color::Rgb(255, 0, 0));

    for _ in 0..8 {
        key(&mut ui, KeyCode::Right);
    }
    snapshot(&mut ui, 60, 16);
    loaded(&mut ui).await;
    let right_pan = paint(&mut ui);
    // Center cell (30, 8) moved into the blue right half!
    assert_eq!(right_pan[(30, 8)].bg, Color::Rgb(0, 0, 255));

    // Press '0' to reset back to Fit.
    key(&mut ui, KeyCode::Char('0'));
    snapshot(&mut ui, 60, 16);
    loaded(&mut ui).await;
    let reset = paint(&mut ui);
    let title: String = (0..60).map(|x| reset[(x, 0)].symbol()).collect();
    assert!(title.contains("Fit 280%"), "{title}");
}
