use crate::{
    error::{Result, UibeniError},
    manifest::AxisItem,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

struct PresetEntryDef {
    id: &'static str,
    fields: &'static [(&'static str, &'static str)],
}

const EMOTION_CORE6: &[PresetEntryDef] = &[
    PresetEntryDef {
        id: "Default",
        fields: &[
            ("framing", "upper body"),
            ("tags", "calm expression, looking at viewer"),
            ("neg", "angry, sad, crying, grimace"),
            ("pose_hint", "Standing naturally in relaxed everyday posture, gentle eye contact."),
            ("when_to_use", "평시 기본 대화 및 자연스러운 대면"),
        ],
    },
    PresetEntryDef {
        id: "Smile",
        fields: &[
            ("framing", "upper body"),
            ("tags", "light smile, soft gaze, looking at viewer"),
            ("neg", "angry, sad, frown, displeased, crying"),
            ("pose_hint", "Offering a warm welcoming smile with relaxed shoulders."),
            ("when_to_use", "기쁨·호감·다정한 미소"),
        ],
    },
    PresetEntryDef {
        id: "Blush",
        fields: &[
            ("framing", "portrait, close-up, depth of field"),
            ("tags", "blush, parted lips, looking to the side, shy"),
            ("neg", "expressionless, cold gaze, angry, grin"),
            ("pose_hint", "Averting gaze bashfully with fingertips brushing near cheek or collar."),
            ("when_to_use", "칭찬·설렘·수줍은 반응"),
        ],
    },
    PresetEntryDef {
        id: "Angry",
        fields: &[
            ("framing", "upper body"),
            ("tags", "-smile, -gentle smile, -light smile, angry, furrowed brow, sharp gaze, closed mouth"),
            ("neg", "smile, light smile, gentle smile, happy, grin, laughing, relaxed"),
            ("pose_hint", "Narrowing eyes in tense displeasure with taut posture."),
            ("when_to_use", "분노·경계·단호한 질책"),
        ],
    },
    PresetEntryDef {
        id: "Sad",
        fields: &[
            ("framing", "portrait, close-up, depth of field"),
            ("tags", "-smile, -gentle smile, -light smile, sad, downcast eyes, watery eyes, downturned mouth"),
            ("neg", "smile, light smile, gentle smile, happy, grin, confident, laughing"),
            ("pose_hint", "Lowering gaze quietly with vulnerable sorrowful expression."),
            ("when_to_use", "상처·슬픔·울먹임·낙담"),
        ],
    },
    PresetEntryDef {
        id: "Surprised",
        fields: &[
            ("framing", "upper body"),
            ("tags", "-calm, surprised, wide eyes, parted lips, light blush"),
            ("neg", "calm, expressionless, half-closed eyes, sleepy"),
            ("pose_hint", "Freezing mid-motion with startled widened eyes."),
            ("when_to_use", "돌발 상황·당황·예상 밖의 행동에 놀람"),
        ],
    },
];

const EMOTION_GAP_MOE: &[PresetEntryDef] = &[
    PresetEntryDef {
        id: "Pamper",
        fields: &[
            ("framing", "pov, from below, close-up"),
            ("tags", "gentle smile, half-closed eyes, soft gaze, looking down"),
            ("neg", "angry, cold gaze, scowl, scared"),
            ("pose_hint", "Leaning over affectionately from above with soothing warmth."),
            ("when_to_use", "다정한 응석 받아주기·무릎베개·위안"),
        ],
    },
    PresetEntryDef {
        id: "Smug",
        fields: &[
            ("framing", "upper body"),
            ("tags", "smirk, smug, half-closed eyes, sideways glance, chin up"),
            ("neg", "sad, crying, scared, flustered"),
            ("pose_hint", "Tilting chin with a teasing confident smirk."),
            ("when_to_use", "여유로운 도발·승기·능글맞은 놀림"),
        ],
    },
    PresetEntryDef {
        id: "Jealous",
        fields: &[
            ("framing", "upper body"),
            ("tags", "-smile, -gentle smile, jitome, pout, puffed cheeks, light blush, sideways glance"),
            ("neg", "smile, gentle smile, happy, laughing, cheerful"),
            ("pose_hint", "Glaring sideways with a sulky pout and crossed arms."),
            ("when_to_use", "질투·삐짐·토라진 눈치"),
        ],
    },
    PresetEntryDef {
        id: "Tantrum",
        fields: &[
            ("framing", "cowboy shot"),
            ("tags", "-smile, -calm, annoyed, v-shaped eyebrows, blush, open mouth, clenched fists"),
            ("neg", "calm, expressionless, gentle smile"),
            ("pose_hint", "Flustered outburst with clenched fists and heated blush."),
            ("when_to_use", "앙칼진 투정·발끈·츤데레 폭발"),
        ],
    },
    PresetEntryDef {
        id: "Crying",
        fields: &[
            ("framing", "portrait, close-up, depth of field"),
            ("tags", "-smile, -gentle smile, tears, crying, streaming tears, trembling, blush, parted lips"),
            ("neg", "smile, gentle smile, happy, grin, calm, smug"),
            ("pose_hint", "Trembling as warm tears spill down flushed cheeks."),
            ("when_to_use", "감정 붕괴·오열·진심 토로"),
        ],
    },
    PresetEntryDef {
        id: "Exhausted",
        fields: &[
            ("framing", "upper body"),
            ("tags", "-smile, exhausted, heavy breathing, sweat, half-closed eyes, parted lips, messy hair"),
            ("neg", "energetic, cheerful, grin"),
            ("pose_hint", "Catching breath wearily with damp hair strands clinging to cheek."),
            ("when_to_use", "기진맥진·과로·지친 휴식"),
        ],
    },
];

const EMOTION_COMBAT: &[PresetEntryDef] = &[
    PresetEntryDef {
        id: "CombatCold",
        fields: &[
            ("framing", "cowboy shot, dutch angle"),
            ("tags", "-smile, -gentle smile, -light smile, serious, cold gaze, narrowed eyes, closed mouth, wind"),
            ("neg", "smile, light smile, gentle smile, happy, blush, relaxed"),
            ("pose_hint", "Poised in razor-sharp combat readiness with lethal calm."),
            ("when_to_use", "냉철한 전투 돌입·살기·결전 태세"),
        ],
    },
    PresetEntryDef {
        id: "BattleFocus",
        fields: &[
            ("framing", "cowboy shot, dynamic angle"),
            ("tags", "-smile, intense gaze, furrowed brow, dynamic pose, motion lines, wind"),
            ("neg", "smile, relaxed, static, sleepy"),
            ("pose_hint", "Lunging into action with focused intensity and billowing hair."),
            ("when_to_use", "격렬한 교전·돌격·스킬 발동"),
        ],
    },
    PresetEntryDef {
        id: "Injured",
        fields: &[
            ("framing", "upper body, dutch angle"),
            ("tags", "-smile, wince, sweat, heavy breathing, blood on cheek, torn clothes, furrowed brow"),
            ("neg", "smile, happy, clean, relaxed"),
            ("pose_hint", "Pressing one hand against shoulder while glaring forward through pain."),
            ("when_to_use", "부상·고전·위기 속 버티기"),
        ],
    },
    PresetEntryDef {
        id: "Cornered",
        fields: &[
            ("framing", "from above, cowboy shot"),
            ("tags", "-smile, -confident, scared, wide eyes, trembling, sweat, sitting, looking up"),
            ("neg", "smile, confident, smug, calm"),
            ("pose_hint", "Backing against a wall looking up with tense breathless vulnerability."),
            ("when_to_use", "절체절명 궁지·제압당함·패배 직전"),
        ],
    },
];

const EMOTION_SPICY: &[PresetEntryDef] = &[
    PresetEntryDef {
        id: "AllureTease",
        fields: &[
            ("framing", "upper body, close-up, depth of field"),
            ("tags", "suggestive, seductive smile, half-closed eyes, parted lips, light blush, leaning forward, cleavage"),
            ("neg", "angry, cold gaze, scared, crying, stiff"),
            ("pose_hint", "Leaning in close at intimate distance, tilting head with a sultry teasing gaze and glossy lips."),
            ("when_to_use", "은근한 유혹·밀착 스킨십·요염한 도발"),
        ],
    },
    PresetEntryDef {
        id: "FlusteredHeat",
        fields: &[
            ("framing", "portrait, close-up, depth of field"),
            ("tags", "-calm, nsfw, suggestive, full-face blush, heavy breathing, watery eyes, sweat, parted lips, partially unbuttoned, off shoulder"),
            ("neg", "calm, expressionless, cold gaze, distant"),
            ("pose_hint", "Breathing raggedly with feverish flushed cheeks, dewy collarbone, and loosened collar slipping off one shoulder."),
            ("when_to_use", "고조된 흥분·달아오른 숨결·옷매무새가 흐트러진 밀착"),
        ],
    },
    PresetEntryDef {
        id: "ShyCover",
        fields: &[
            ("framing", "cowboy shot"),
            ("tags", "-smile, -confident, nsfw, suggestive, embarrassed, covering breasts, arms over chest, averted gaze, full-face blush, trembling, watery eyes"),
            ("neg", "confident, grin, calm, expressionless"),
            ("pose_hint", "Crossing both arms defensively over chest with burning ears and bashful trembling posture."),
            ("when_to_use", "옷차림 노출·불의의 접촉·수치심에 몸을 가리는 반응"),
        ],
    },
    PresetEntryDef {
        id: "Afterglow",
        fields: &[
            ("framing", "from above, upper body, close-up"),
            ("tags", "nsfw, suggestive, lying on back, on bed, messy hair, soft blush, shiny skin, sweat, half-closed eyes, parted lips, bed sheet"),
            ("neg", "angry, standing, energetic, harsh lighting"),
            ("pose_hint", "Resting languidly against rumpled sheets in warm dim bedside light with dewy skin and dazed affectionate gaze."),
            ("when_to_use", "침실 밀회·깊은 스킨십 직후의 나른한 여운"),
        ],
    },
    PresetEntryDef {
        id: "WetCling",
        fields: &[
            ("framing", "cowboy shot"),
            ("tags", "nsfw, suggestive, wet hair, wet clothes, see-through clothes, water droplets, shiny skin, blush, parted lips"),
            ("neg", "dry, heavy coat, angry"),
            ("pose_hint", "Damp translucent fabric clinging to body contours with glistening water droplets across skin."),
            ("when_to_use", "소나기·온천·목욕·물에 젖어 살결이 비치는 상황"),
        ],
    },
    PresetEntryDef {
        id: "LapInvite",
        fields: &[
            ("framing", "from above, cowboy shot"),
            ("tags", "suggestive, sitting, wariza, looking up, blush, light smile, parted lips, thighs, partially unbuttoned"),
            ("neg", "angry, cold gaze, standing"),
            ("pose_hint", "Sitting softly and looking up invitingly with flushed cheeks and relaxed open posture."),
            ("when_to_use", "단둘이 남은 실내·야릇한 권유·밀실 독대"),
        ],
    },
];

const OUTFIT_STANDARD_STATES: &[PresetEntryDef] = &[
    PresetEntryDef {
        id: "Clean",
        fields: &[
            ("tags", ""),
            ("neg", "torn clothes, dirty clothes"),
            ("prose_delta", "Neatly worn attire."),
        ],
    },
    PresetEntryDef {
        id: "Relaxed",
        fields: &[
            ("tags", "unbuttoned, rolled-up sleeves"),
            ("neg", "stiff posture"),
            (
                "prose_delta",
                "Outer layer set aside, collar loosely unbuttoned in casual comfort.",
            ),
        ],
    },
    PresetEntryDef {
        id: "Disheveled",
        fields: &[
            (
                "tags",
                "messy hair, partially unbuttoned, off shoulder, open clothes",
            ),
            ("neg", "neat, tidy"),
            (
                "prose_delta",
                "Rumpled loosened attire slipping slightly off one shoulder.",
            ),
        ],
    },
    PresetEntryDef {
        id: "Soaked",
        fields: &[
            (
                "tags",
                "wet hair, wet clothes, see-through clothes, water droplets",
            ),
            ("neg", "dry"),
            (
                "prose_delta",
                "Thoroughly drenched hair and damp translucent clothes clinging to skin.",
            ),
        ],
    },
    PresetEntryDef {
        id: "BattleWorn",
        fields: &[
            (
                "tags",
                "torn clothes, dirty clothes, stained clothes, sweat, blood on clothes",
            ),
            ("neg", "pristine, clean"),
            (
                "prose_delta",
                "Scuffed battle-damaged attire with frayed edges and smudges of dust.",
            ),
        ],
    },
    PresetEntryDef {
        id: "Boudoir",
        fields: &[
            (
                "tags",
                "nsfw, suggestive, lingerie, sheer negligee, bare shoulders, collarbone, bare legs",
            ),
            ("neg", "armor, heavy jacket, boots"),
            (
                "prose_delta",
                "Delicate translucent satin sleepwear and soft lace trim over bare shoulders.",
            ),
        ],
    },
];

const FRAMING_STANDARD5: &[PresetEntryDef] = &[
    PresetEntryDef {
        id: "portrait_close",
        fields: &[
            ("tags", "portrait, close-up, depth of field"),
            ("tier", "portrait"),
        ],
    },
    PresetEntryDef {
        id: "upper_body",
        fields: &[("tags", "upper body"), ("tier", "upper")],
    },
    PresetEntryDef {
        id: "cowboy_shot",
        fields: &[("tags", "cowboy shot"), ("tier", "cowboy")],
    },
    PresetEntryDef {
        id: "pov_angle",
        fields: &[("tags", "pov, from below"), ("tier", "upper")],
    },
    PresetEntryDef {
        id: "full_body",
        fields: &[("tags", "full body"), ("tier", "full")],
    },
];

fn lookup_preset_pack(name: &str) -> Option<(&'static str, &'static [PresetEntryDef])> {
    match name.trim().to_ascii_lowercase().as_str() {
        "core6" | "emotion.core6" => Some(("emotion", EMOTION_CORE6)),
        "gap_moe" | "gap-moe" | "emotion.gap_moe" => Some(("emotion", EMOTION_GAP_MOE)),
        "combat" | "emotion.combat" => Some(("emotion", EMOTION_COMBAT)),
        "spicy" | "ecchi" | "allure" | "emotion.spicy" => Some(("emotion", EMOTION_SPICY)),
        "standard_states" | "outfit_states" | "state.standard" => {
            Some(("outfit_state", OUTFIT_STANDARD_STATES))
        }
        "standard5" | "framings" | "framing.standard5" => Some(("framing", FRAMING_STANDARD5)),
        _ => None,
    }
}

fn entry_to_axis_item(entry: &PresetEntryDef) -> AxisItem {
    let mut fields = BTreeMap::new();
    for &(k, v) in entry.fields {
        fields.insert(k.to_string(), v.to_string());
    }
    AxisItem {
        id: entry.id.to_string(),
        seed: None,
        fields,
    }
}

pub fn expand_axis_spec_items(
    axis_name: &str,
    presets: &[String],
    exclude: &[String],
    custom_items: Vec<AxisItem>,
) -> Result<Vec<AxisItem>> {
    let excluded: BTreeSet<&str> = exclude.iter().map(String::as_str).collect();
    let mut items: Vec<AxisItem> = Vec::new();
    let mut index_by_id: BTreeMap<String, usize> = BTreeMap::new();

    for preset_name in presets {
        let Some((_, entries)) = lookup_preset_pack(preset_name) else {
            return Err(UibeniError::Manifest(format!(
                "unknown preset '{}' in axis '{}' (expected core6 | gap_moe | combat | spicy | standard_states | standard5)",
                preset_name, axis_name
            )));
        };
        for entry in entries {
            if excluded.contains(entry.id) {
                continue;
            }
            let item = entry_to_axis_item(entry);
            if let Some(&idx) = index_by_id.get(&item.id) {
                items[idx] = item;
            } else {
                index_by_id.insert(item.id.clone(), items.len());
                items.push(item);
            }
        }
    }

    for mut custom in custom_items {
        if excluded.contains(custom.id.as_str()) {
            continue;
        }
        if let Some(&idx) = index_by_id.get(&custom.id) {
            if custom.seed.is_some() {
                items[idx].seed = custom.seed;
            }
            for (k, v) in custom.fields {
                items[idx].fields.insert(k, v);
            }
        } else {
            enrich_outfit_virtual_fields(&mut custom);
            index_by_id.insert(custom.id.clone(), items.len());
            items.push(custom);
        }
    }

    for item in &mut items {
        enrich_outfit_virtual_fields(item);
    }

    Ok(items)
}

fn join_non_empty(parts: &[Option<&str>]) -> String {
    parts
        .iter()
        .flatten()
        .map(|s| s.trim().trim_matches(',').trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn enrich_outfit_virtual_fields(item: &mut AxisItem) {
    let has_parts = ["head", "outer", "top", "bottom", "legs", "feet"]
        .iter()
        .any(|k| item.fields.contains_key(*k));
    if !has_parts {
        return;
    }

    let head = item.fields.get("head").map(String::as_str);
    let outer = item.fields.get("outer").map(String::as_str);
    let top = item.fields.get("top").map(String::as_str);
    let bottom = item.fields.get("bottom").map(String::as_str);
    let legs = item.fields.get("legs").map(String::as_str);
    let feet = item.fields.get("feet").map(String::as_str);

    let portrait = join_non_empty(&[head, top]);
    let upper = join_non_empty(&[head, outer, top]);
    let cowboy = join_non_empty(&[head, outer, top, bottom, legs]);
    let full = join_non_empty(&[head, outer, top, bottom, legs, feet]);
    let lower = join_non_empty(&[bottom, legs, feet]);
    let foot_focus = join_non_empty(&[legs, feet]);
    let relaxed = join_non_empty(&[head, top, bottom, legs, Some("unbuttoned collar")]);
    let spicy = join_non_empty(&[head, top, legs, Some("partially unbuttoned, off shoulder")]);

    item.fields
        .entry("portrait".to_string())
        .or_insert(portrait);
    item.fields.entry("upper".to_string()).or_insert(upper);
    item.fields.entry("cowboy".to_string()).or_insert(cowboy);
    item.fields
        .entry("full".to_string())
        .or_insert(full.clone());
    item.fields.entry("lower".to_string()).or_insert(lower);
    item.fields
        .entry("foot_focus".to_string())
        .or_insert(foot_focus);
    item.fields.entry("relaxed".to_string()).or_insert(relaxed);
    item.fields.entry("spicy".to_string()).or_insert(spicy);
    item.fields.entry("tags".to_string()).or_insert(full);
}

pub fn select_visible_outfit<'a>(item: &'a AxisItem, framing_hint: &str) -> &'a str {
    let lower = framing_hint.to_ascii_lowercase();
    let has_anatomical_parts = ["head", "outer", "top", "bottom", "legs", "feet"]
        .iter()
        .any(|k| item.fields.contains_key(*k));

    if has_anatomical_parts && (lower.contains("hand focus") || lower.contains("hand_focus")) {
        return item
            .fields
            .get("hand_focus")
            .map(String::as_str)
            .unwrap_or("");
    }

    let preferred_key = if lower.contains("foot focus") || lower.contains("foot_focus") {
        "foot_focus"
    } else if lower.contains("lower body") || lower.contains("lower_body") {
        "lower"
    } else if lower.contains("full body") || lower.contains("full_body") {
        "full"
    } else if lower.contains("cowboy")
        || lower.contains("feet out of frame")
        || lower.contains("feet_out_of_frame")
    {
        "cowboy"
    } else if lower.contains("portrait")
        || lower.contains("eye focus")
        || lower.contains("eye_focus")
        || lower.contains("close-up")
        || lower.contains("closeup")
    {
        "portrait"
    } else {
        "upper"
    };

    if has_anatomical_parts && matches!(preferred_key, "lower" | "foot_focus") {
        return item
            .fields
            .get(preferred_key)
            .map(String::as_str)
            .unwrap_or("");
    }

    item.fields
        .get(preferred_key)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| item.fields.get("tags").filter(|s| !s.trim().is_empty()))
        .or_else(|| item.fields.get("char").filter(|s| !s.trim().is_empty()))
        .map(String::as_str)
        .unwrap_or("")
}

pub fn preset_catalog_json() -> Value {
    let pack_json = |name: &str, category: &str, desc: &str, entries: &[PresetEntryDef]| {
        json!({
            "name": name,
            "category": category,
            "description": desc,
            "items": entries.iter().map(|e| {
                let mut map = serde_json::Map::new();
                for &(k, v) in e.fields {
                    map.insert(k.to_string(), Value::String(v.to_string()));
                }
                json!({
                    "id": e.id,
                    "fields": map,
                })
            }).collect::<Vec<_>>(),
        })
    };

    json!({
        "presets": [
            pack_json("core6", "emotion", "모든 캐릭터 공용 기본 6감정 (Default, Smile, Blush, Angry, Sad, Surprised; 자동 -smile 차감 포함)", EMOTION_CORE6),
            pack_json("gap_moe", "emotion", "관계·로맨스·갭모에 확장 6감정 (Pamper, Smug, Jealous, Tantrum, Crying, Exhausted)", EMOTION_GAP_MOE),
            pack_json("combat", "emotion", "전투·위기·긴장 확장 4감정 (CombatCold, BattleFocus, Injured, Cornered)", EMOTION_COMBAT),
            pack_json("spicy", "emotion", "살짝 야한 매혹·에치·침실 여운 확장 6감정 (AllureTease, FlusteredHeat, ShyCover, Afterglow, WetCling, LapInvite)", EMOTION_SPICY),
            pack_json("standard_states", "outfit_state", "복장 착의 상태 변이 6종 (Clean, Relaxed, Disheveled, Soaked, BattleWorn, Boudoir)", OUTFIT_STANDARD_STATES),
            pack_json("standard5", "framing", "카메라 프레이밍 표준 5종 (portrait_close, upper_body, cowboy_shot, pov_angle, full_body)", FRAMING_STANDARD5),
        ],
        "syntax_helpers": {
            "axis_presets": "axes.<name>: { presets: [core6, spicy], exclude: [Surprised], items: [...] }",
            "five_part_outfit": "outfit 항목에 head/outer/top/bottom/legs/feet 작성 시 portrait/upper/cowboy/full/lower/foot_focus/relaxed/spicy 가상 필드 자동 생성",
            "visible_outfit_fn": "@visible_outfit(outfit, {{emotion.framing}}) — 9종 카메라 프레이밍(portrait/eye_focus/upper_body/cowboy_shot/feet_out_of_frame/full_body/lower_body/foot_focus/hand_focus)에 보이는 의상 부위만 자동 선택",
            "optional_field": "{{axis.field?}} — 해당 필드가 비어 있거나 생략된 항목에서도 오류 없이 빈 문자열로 치환",
            "profile_default_var": "{{var_name | default_value}} — 프로필 템플릿에서 슬롯 변수가 비어 있을 때 기본값 사용 (예: {{cast_tags | 1girl, solo}})",
            "characters_bridge": "characters: [{ id, name, gender, appearance, outfits_axis, reference_image_id, reference_crop, asset_aliases }] 선언 시 {{char.<id>.appearance}}로 재사용하고 uibeni_export가 Uimori v0.63 uimori_entity_projections(최대 1000엔티티·50복장·storyUi.assetAliases)·uimori_visual_assets 및 레거시 illustration-profiles.json을 자동 생성 (cast.yaml·work.yaml·visuals.yaml·assets.yaml 워크스페이스에서는 레거시 JSON 생략)",
            "uimori_visual_spec": "rules/overrides/slots의 visual: { role, entity_id, location_id, outfit_id, expression, event, aliases, tags, use, framing: { focalX, focalY, scale }, alt, allowed_use, set_as_portrait, theme_asset_name } 선언 시 Uimori v0.63 NativeVisualAsset·theme-asset 메타데이터 자동 컴파일",
            "inline_negative_subtraction": "프롬프트 내 '-smile, -coat' 표기 시 양수 프롬프트의 동일 태그를 자동 제거하고 negative_prompt로 이관",
            "freeform_slots": "uibeni.yaml 최상위 'slots:' 배열로 축 규칙에 구애받지 않는 재량 비정형 컷(다인 CG, 특수 소품, 전용 에치 씬 등)을 자유 추가",
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_visible_outfit_matches_all_nine_uimori_framings() {
        let mut item = AxisItem {
            id: "School".to_string(),
            seed: None,
            fields: BTreeMap::from([
                ("head".to_string(), "beret".to_string()),
                ("outer".to_string(), "navy capelet".to_string()),
                ("top".to_string(), "white blouse".to_string()),
                ("bottom".to_string(), "pleated skirt".to_string()),
                ("legs".to_string(), "black thighhighs".to_string()),
                ("feet".to_string(), "brown loafers".to_string()),
            ]),
        };
        enrich_outfit_virtual_fields(&mut item);

        assert_eq!(
            select_visible_outfit(&item, "portrait, close-up"),
            "beret, white blouse"
        );
        assert_eq!(
            select_visible_outfit(&item, "eye_focus"),
            "beret, white blouse"
        );
        assert_eq!(
            select_visible_outfit(&item, "upper body"),
            "beret, navy capelet, white blouse"
        );
        assert_eq!(
            select_visible_outfit(&item, "cowboy shot"),
            "beret, navy capelet, white blouse, pleated skirt, black thighhighs"
        );
        assert_eq!(
            select_visible_outfit(&item, "feet_out_of_frame"),
            "beret, navy capelet, white blouse, pleated skirt, black thighhighs"
        );
        assert_eq!(
            select_visible_outfit(&item, "full body"),
            "beret, navy capelet, white blouse, pleated skirt, black thighhighs, brown loafers"
        );
        assert_eq!(
            select_visible_outfit(&item, "lower body"),
            "pleated skirt, black thighhighs, brown loafers"
        );
        assert_eq!(
            select_visible_outfit(&item, "foot_focus"),
            "black thighhighs, brown loafers"
        );
        assert_eq!(select_visible_outfit(&item, "hand_focus"), "");
    }
}
