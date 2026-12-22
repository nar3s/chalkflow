use serde_json::{json, Value};

pub fn extend(tools: &mut Vec<Value>) {
    let name = json!({"type":"string","description":"Unique session name, e.g. triangle-base"});
    let page = json!({"type":"integer","minimum":1,"maximum":100000});
    let svg = json!({"type":"string","description":"Complete static SVG with xmlns and viewBox. Use paths, curves, fills, text, gradients. No scripts or external resources."});
    let duration = json!({"type":"integer","minimum":100,"maximum":60000,"description":"Animation time in milliseconds, default 2500"});
    let mut add = |tool: &str, description: &str, properties: Value, required: &[&str]| {
        tools.push(json!({"name":tool,"description":description,
            "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
            "annotations":{"destructiveHint":matches!(tool,"clear_page"|"erase_piece"|"morph_piece"|"rewrite_piece"|"rewrite_step"|"undo_tutor"|"redo_tutor"),"readOnlyHint":matches!(tool,"list_pages"|"cue_status"|"find_space")}}));
    };
    let turn = json!({"type":"string","description":"Opaque token from begin_turn. Omit for the current turn."});
    let cue_id = json!({"type":"string","minLength":1,"description":"Unique within the turn. Reuse only for an identical retry."});
    add(
        "begin_turn",
        "Start a new explanation, superseding your previous turn. Reuse host_turn_id only for retries.",
        json!({"host_turn_id":{"type":"string"}}),
        &[],
    );
    add(
        "cue",
        concat!("Before speaking about a named piece, reveal staged artwork or focus visible artwork until release. ",
                "Wait for milestone_reached. If pending, use cue_status with the returned turn and cue_id. ",
                "For offscreen targets, ask before moving the board. After Stop call begin_turn only for a new explanation."),
        json!({
            "name":{"type":"string","description":"Required for focus and reveal"},
            "turn":turn,
            "cue_id":cue_id,
            "effect":{"enum":["reveal","focus","release"]},
            "sequence":{"type":"integer","minimum":1},
            "target_version":{"type":"string","description":"Version returned by list_pages. Include for delayed work."},
            "milestone":{"enum":["first_frame_submitted","complete"]},
            "duration_ms":{"type":"integer","minimum":50,"maximum":60000,"description":"Reveal time, default 1000."},
            "deadline_ms":{"type":"integer","minimum":100,"maximum":120000,"description":"Maximum total wait including time offscreen, default 15000."}
        }),
        &["cue_id","effect"],
    );
    add(
        "cue_status",
        "Read a cue without replaying it. Submission does not prove the learner saw it.",
        json!({"turn":turn,"cue_id":cue_id}),
        &["turn", "cue_id"],
    );
    add(
        "interrupt",
        "Cancel this client's specified or latest turn and release its focus.",
        json!({"turn":turn}),
        &[],
    );
    for (tool,key,description,input) in [
        ("draw_svg","svg","Draw one named piece from raw SVG. Send independently addressable parts as separate named calls. Omit hidden to draw now.",svg.clone()),
        ("write_math","tex","Typeset TeX math including fractions, equations and matrices. Omit dollar delimiters.",json!({"type":"string"})),
        ("put_image","base64","Insert an image supplied by the user as base64 PNG or JPEG bytes without a URL prefix.",json!({"type":"string"}))
    ]{
        add(tool,description,json!({"name":name,(key):input,"page":page,"duration_ms":duration,
            "bounds":{"type":"array","items":{"type":"number"},"minItems":4,"maxItems":4,"description":"[x,y,width,height] on 1000 by 700 canvas from top left. Fits proportionally."},
            "hidden":{"type":"boolean","description":"Stage invisibly. During live narration call cue with effect reveal, then wait for milestone_reached."}}),&["name",key]);
    }
    add(
        "reveal_piece",
        "Immediately commit visibility and replay. For interruptible staged answers use cue with effect reveal instead.",
        json!({"name":name,"duration_ms":duration}),
        &["name"],
    );
    add(
        "highlight_piece",
        "Briefly glow around a visible named piece. Hidden targets are rejected.",
        json!({"name":name,"duration_ms":duration}),
        &["name"],
    );
    add(
        "move_items",
        concat!("Select and move visible tutor items together on one page. Use either names from list_pages ",
            "or a region containing whole pieces and diagram shapes (label anchors count). ",
            "Use preview=true first for ambiguous selections. Student ink and proof steps stay fixed. ",
            "Example: dx=-100 moves left 100 units. Use read_board to verify."),
        json!({
            "page":page,
            "names":{"type":"array","items":name,"minItems":1,"maxItems":100,"uniqueItems":true},
            "region":{"type":"array","items":{"type":"number"},"minItems":4,"maxItems":4,
                      "description":"[left,top,width,height] in 1000 by 700 page coordinates"},
            "dx":{"type":"number","description":"Horizontal shift. Negative left, positive right."},
            "dy":{"type":"number","description":"Vertical shift. Negative up, positive down."},
            "preview":{"type":"boolean","description":"Return selection and allowed shifts without changing anything."}
        }),
        &[],
    );
    let block_id = json!({"type":"string","minLength":1});
    let region = json!({"type":"array","minItems":4,"maxItems":4,"items":{"type":"number"},"description":"[left,top,width,height] within 1000 by 700"});
    let point = json!({"type":"array","minItems":2,"maxItems":2,"items":{"type":"number"},"description":"[x,y] in 1000 by 700 page coordinates"});
    add(
        "point_at",
        "Show a temporary moving pointer on the current page. Choose one visible piece name, point or region. Defaults to four seconds. Use clear=true to dismiss.",
        json!({"page":page,"point":point,"name":name,"region":region,
            "color":{"type":"string","enum":proof_companion::diagram::COLORS},
            "seconds":{"type":"number","minimum":0.5,"maximum":60},"clear":{"type":"boolean"}}),
        &[],
    );
    add(
        "zoom_to",
        "Focus the learner's current view on one visible name, region or point. Automatically fit the target or request factor 1–8. Use reset=true for the whole page. Does not resize saved work.",
        json!({"page":page,"point":point,"name":name,"region":region,
            "factor":{"type":"number","minimum":1,"maximum":8},"reset":{"type":"boolean"}}),
        &[],
    );
    add(
        "find_space",
        "Find an estimated empty [x,y,width,height] for new artwork. Checks visible persistent drawings, text and handwriting, not temporary highlights. Defaults to 300 by 180 and padding 12. If found=false try smaller dimensions or another page. No changes are made.",
        json!({"page":page,"width":{"type":"number","minimum":1,"maximum":1000},
            "height":{"type":"number","minimum":1,"maximum":700},
            "padding":{"type":"number","minimum":0,"maximum":100}}),
        &[],
    );
    add("select_items","Select visible tutor objects on one page using names or a rectangle enclosing whole shapes. Returns selection_id, bounds and count. Student ink and hidden items stay excluded.",
        json!({"page":page,"names":{"type":"array","items":name,"minItems":1,"maxItems":100,"uniqueItems":true},"region":region}),&[]);
    add("stage_selection","Stage independent hidden copies of named tutor artwork on another page for a live explanation. Use cue to reveal them.",json!({"selection_id":block_id,"page":page}),&["selection_id","page"]);
    add("rewrite_step","Revise one tutor proof line on the current page by exact original text. Refuses ambiguous matches. Preserves student writing.",json!({"original":{"type":"string"},"text":{"type":"string","maxLength":4000}}),&["original","text"]);
    add("rewrite_piece","Replace a visible named tutor item on the current page with a new SVG or math expression. Supply exactly one of svg or tex. Keeps the name and fits its existing space.",
        json!({"name":name,"svg":svg,"tex":{"type":"string"}}),&["name"]);
    add("transform_selection","Move or resize the selected group. Scale 0.75 means 75 percent. Scale first then apply dx,dy. Use the new selection_id returned after each edit.",
        json!({"selection_id":block_id,"scale":{"type":"number","exclusiveMinimum":0},"anchor":{"enum":["center","top_left","top_right","bottom_left","bottom_right"],"type":"string"},"dx":{"type":"number"},"dy":{"type":"number"},"preview":{"type":"boolean"}}),&["selection_id"]);
    add("copy_selection","Copy selected tutor artwork to the board clipboard. Returns a reusable copy_id for this sharing session.",
        json!({"selection_id":block_id}),&["selection_id"]);
    add("paste_selection","Paste an independent copy on the current or specified page without navigating. Position is the new top-left [x,y]. Returns new names and selection_id.",
        json!({"copy_id":block_id,"page":page,"position":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2},"preview":{"type":"boolean"}}),&["copy_id"]);
    add("undo_tutor","Undo your latest tutor content edit during this sharing session. Never changes student work.",json!({}),&[]);
    add(
        "redo_tutor",
        "Reapply your last undone tutor edit if its targets have not changed.",
        json!({}),
        &[],
    );
    add("morph_piece","Interpolate a visible piece into a new SVG in the same rectangle. Use matching paths or polygons. Hidden targets are rejected.",json!({"name":name,"duration_ms":duration,"svg":svg}),&["name","svg"]);
    add(
        "erase_piece",
        "Remove a single named piece on request.",
        json!({"name":name}),
        &["name"],
    );
    add("clear_page","On explicit request, clear ink and tutor objects on one page. Keeps the proof editor and saved revisions.",json!({"page":page}),&["page"]);
    add(
        "new_page",
        "Move to a blank page after all existing work.",
        json!({}),
        &[],
    );
    add(
        "list_pages",
        "Check Proof Board's current whiteboard page, occupied pages and named pieces. Use for a quick connection check without requesting an image.",
        json!({}),
        &[],
    );
}
