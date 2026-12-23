use super::input::{gguf_input, mlx_input};
use super::media::fixtures;
use super::*;
use crate::model_info::tests::GgufBuilder;

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pivon-{label}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn import_stores_once_by_content_and_reads_the_header() {
    let store = temp_dir("attach-store");
    let png = fixtures::png(640, 480);
    let first = import(&store, "/Users/me/Desktop/chart.png", &png).unwrap();
    let again = import(&store, "copy.png", &png).unwrap();
    assert_eq!(first.id, again.id);
    assert_eq!(first.name, "chart.png");
    assert_eq!(
        (first.kind, first.mime.as_str()),
        (MediaKind::Image, "image/png")
    );
    assert_eq!((first.width, first.height), (Some(640), Some(480)));
    assert!(path_for(&store, &first.id).unwrap().is_file());
    assert_eq!(std::fs::read_dir(&store).unwrap().count(), 1);

    let wav = import(&store, "note.wav", &fixtures::wav(2000)).unwrap();
    assert_eq!((wav.kind, wav.duration_ms), (MediaKind::Audio, Some(2000)));

    let error = import(&store, "notes.txt", b"plain words").unwrap_err();
    assert!(error.to_string().contains("not an image, audio or video"));
    let mut huge = fixtures::png(10, 10);
    huge.resize(MediaKind::Image.max_bytes() as usize + 1, 0);
    assert!(import(&store, "huge.png", &huge).is_err());
}

#[test]
fn ids_from_storage_never_name_paths_outside_the_store() {
    let store = Path::new("/tmp/store");
    assert!(path_for(store, "../../etc/passwd").is_err());
    assert!(path_for(store, &"A".repeat(64)).is_err());
    let id = "a".repeat(64);
    assert_eq!(path_for(store, &id).unwrap(), store.join("aa").join(&id));
}

#[test]
fn content_parts_follow_the_openai_shapes() {
    let store = temp_dir("attach-parts");
    let image = import(&store, "a.png", &fixtures::png(4, 4)).unwrap();
    let part = content_part(&store, &image).unwrap();
    assert_eq!(part["type"], "image_url");
    assert!(part["image_url"]["url"]
        .as_str()
        .unwrap()
        .starts_with("data:image/png;base64,"));
    let audio = import(&store, "a.wav", &fixtures::wav(100)).unwrap();
    let part = content_part(&store, &audio).unwrap();
    assert_eq!(part["type"], "input_audio");
    assert_eq!(part["input_audio"]["format"], "wav");
    assert!(!part["input_audio"]["data"]
        .as_str()
        .unwrap()
        .starts_with("data:"));
}

#[test]
fn unreferenced_files_are_removed() {
    let store = temp_dir("attach-gc");
    let kept = import(&store, "kept.png", &fixtures::png(1, 1)).unwrap();
    let dropped = import(&store, "dropped.png", &fixtures::png(2, 2)).unwrap();
    let referenced = HashSet::from([kept.id.clone()]);
    assert_eq!(remove_unreferenced(&store, &referenced).unwrap(), 1);
    assert!(path_for(&store, &kept.id).unwrap().is_file());
    assert!(!path_for(&store, &dropped.id).unwrap().exists());
}

#[test]
fn image_and_audio_costs_follow_the_profile() {
    // LFM3-Omni's processor: 16-pixel patches merged 2×2, 65,536 to
    // 2,097,152 pixels; audio at 16 kHz, hop 160, encoder stride 8.
    let profile = MediaProfile {
        min_pixels: 65_536,
        max_pixels: 2_097_152,
        audio_tokens_per_second: 12.5,
        ..MediaProfile::default()
    };
    assert_eq!(profile.image_tokens(Some(640), Some(480)), 20 * 15 + 2);
    // A tiny image is scaled up to the minimum.
    assert_eq!(profile.image_tokens(Some(64), Some(64)), 8 * 8 + 2);
    // Unknown size counts as the largest image.
    assert!(profile.image_tokens(None, None) >= 2_000);
    assert_eq!(profile.audio_tokens(Some(4_000)), 50 + 2);
    let fixed = MediaProfile {
        fixed_image_tokens: Some(256),
        ..MediaProfile::default()
    };
    assert_eq!(fixed.image_tokens(Some(4000), Some(3000)), 258);
}

#[test]
fn mlx_folders_report_what_their_config_declares() {
    let folder = temp_dir("attach-mlx");
    let config = serde_json::json!({
        "model_type": "lfm3_omni",
        "vision_config": {"hidden_size": 768},
        "audio_encoder_config": {"hidden_size": 512},
        "text_config": {"hidden_size": 2048},
    });
    std::fs::write(
        folder.join("processor_config.json"),
        serde_json::json!({
            "image_processor": {"patch_size": 16, "merge_size": 2,
                "size": {"shortest_edge": 65536, "longest_edge": 2097152}},
            "feature_extractor": {"sampling_rate": 16000, "hop_length": 160, "encoder_stride": 8},
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        folder.join("video_preprocessor_config.json"),
        r#"{"fps": 2.0}"#,
    )
    .unwrap();
    let input = mlx_input(&folder, &config);
    assert_eq!(
        input.modalities,
        InputModalities {
            image: true,
            audio: true,
            video: true
        }
    );
    assert_eq!(input.profile.max_pixels, 2_097_152);
    assert_eq!(input.profile.audio_tokens_per_second, 12.5);
    assert_eq!(input.modalities.describe(), "images, audio, and video");

    let text_only = mlx_input(&temp_dir("attach-mlx-text"), &serde_json::json!({}));
    assert!(!text_only.modalities.any());
    // An empty leftover section and no processor: a text model.
    let leftover = mlx_input(
        &temp_dir("attach-mlx-leftover"),
        &serde_json::json!({"vision_config": {}}),
    );
    assert!(!leftover.modalities.any());
}

fn write_projector(path: &Path, width: u32, audio: bool) {
    let builder = GgufBuilder::default()
        .str("general.architecture", "clip")
        .bool("clip.has_vision_encoder", true)
        .bool("clip.has_audio_encoder", audio)
        .u32("clip.vision.patch_size", 14)
        .u32("clip.vision.image_size", 896)
        .u32("clip.vision.projector.scale_factor", 4)
        .u32("clip.vision.projection_dim", width);
    std::fs::write(path, builder.build().0).unwrap();
}

#[test]
fn a_projector_is_matched_by_width_and_name() {
    let folder = temp_dir("attach-mmproj");
    let model = folder.join("Gemma-3-4B-it-Q4_K_M.gguf");
    std::fs::write(&model, b"x").unwrap();
    assert_eq!(gguf_input(&model, Some(2560)), ModelInput::default());

    // A projector for a model of another width is not this model's.
    write_projector(&folder.join("mmproj-Other-F16.gguf"), 4096, false);
    assert!(!gguf_input(&model, Some(2560)).modalities.any());

    write_projector(&folder.join("mmproj-F16.gguf"), 2560, false);
    let input = gguf_input(&model, Some(2560));
    assert!(input.modalities.image && !input.modalities.audio);
    assert_eq!(input.projector, Some(folder.join("mmproj-F16.gguf")));
    // (896 / 14)² patches pooled 4×4.
    assert_eq!(input.profile.fixed_image_tokens, Some(256));

    // Two unnamed projectors of the right width are ambiguous; a named one
    // settles it.
    write_projector(&folder.join("mmproj-BF16.gguf"), 2560, false);
    assert!(!gguf_input(&model, Some(2560)).modalities.any());
    std::fs::create_dir_all(folder.join("mmproj")).unwrap();
    write_projector(
        &folder.join("mmproj").join("mmproj-gemma-3-4b-it-f16.gguf"),
        2560,
        true,
    );
    let input = gguf_input(&model, Some(2560));
    assert!(input.modalities.audio);
}

#[test]
fn sniff_classifies_iso_bmff_ftyp_brands_accurately() {
    let ftyp = |brand: &[u8; 4]| {
        let mut buf = vec![0, 0, 0, 16];
        buf.extend_from_slice(b"ftyp");
        buf.extend_from_slice(brand);
        buf.extend_from_slice(&[0, 0, 0, 0]);
        buf
    };
    for brand in [b"heic", b"heix", b"hevc", b"mif1", b"msf1"] {
        assert_eq!(
            sniff(&ftyp(brand), "photo.heic"),
            Some((MediaKind::Image, "image/heic"))
        );
    }
    for brand in [b"avif", b"avis"] {
        assert_eq!(
            sniff(&ftyp(brand), "photo.avif"),
            Some((MediaKind::Image, "image/avif"))
        );
    }
    for brand in [b"M4A ", b"M4B "] {
        assert_eq!(
            sniff(&ftyp(brand), "track.bin"),
            Some((MediaKind::Audio, "audio/mp4"))
        );
    }
    assert_eq!(
        sniff(&ftyp(b"qt  "), "clip.mov"),
        Some((MediaKind::Video, "video/quicktime"))
    );
    for brand in [
        b"isom", b"iso2", b"mp41", b"mp42", b"avc1", b"dash", b"M4V ", b"3gp4", b"3gp5",
    ] {
        assert_eq!(
            sniff(&ftyp(brand), "clip.mp4"),
            Some((MediaKind::Video, "video/mp4"))
        );
    }
    assert_eq!(sniff(&ftyp(b"XXXX"), "unknown.bin"), None);
}
