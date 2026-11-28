//! Attaching images: pasted or dropped paths, and how they show in the chat.

use pigeon_tui::{image_paths, with_images};

fn png(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    let img = image::DynamicImage::ImageRgba8(image::RgbaImage::new(4, 3));
    img.save(&p).unwrap();
    p
}

#[test]
fn pasted_paths() {
    let t = tempfile::tempdir().unwrap();
    let a = png(t.path(), "a.png");
    let b = png(t.path(), "with space.png");
    std::fs::write(t.path().join("notes.txt"), "hi").unwrap();
    assert_eq!(image_paths(&a.display().to_string()), vec![a.clone()]);
    assert_eq!(image_paths(&format!("'{}'", b.display())), vec![b.clone()]);
    assert_eq!(
        image_paths(&format!("file://{}", a.display())),
        vec![a.clone()]
    );
    assert_eq!(
        image_paths(&format!("{}\n{}", a.display(), b.display())),
        vec![a.clone(), b]
    );
    // Ordinary text and non-images are pasted as text.
    assert!(image_paths("fix the bug in a.png please").is_empty());
    assert!(image_paths(&t.path().join("notes.txt").display().to_string()).is_empty());
    assert!(
        image_paths(&format!(
            "{} {}",
            a.display(),
            t.path().join("notes.txt").display()
        ))
        .is_empty()
    );
}

#[test]
fn chat_labels() {
    let i = pigeon_core::ImageRef {
        media_type: "image/png".into(),
        path: "/x.png".into(),
        width: 640,
        height: 480,
    };
    assert_eq!(
        with_images("look".into(), std::slice::from_ref(&i)),
        "look\n[Image #1 640×480]"
    );
    assert_eq!(
        with_images(String::new(), &[i.clone(), i]),
        "[Image #1 640×480] [Image #2 640×480]"
    );
    assert_eq!(with_images("plain".into(), &[]), "plain");
}
