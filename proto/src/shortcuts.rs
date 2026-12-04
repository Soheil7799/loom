//! Every keyboard shortcut of loom's window, by what it is for: what its cheatsheet (Ctrl+/)
//! shows, in either window.

/// Shortcuts by section. Alternatives are separated by " / "; a note in parentheses is shown
/// after the keys.
pub const SECTIONS: &[(&str, &[(&str, &str)])] = &[
    (
        "Agents",
        &[
            ("Ctrl+Shift+P", "Command palette: every action by name"),
            ("Ctrl+N", "New agent, or resume a past conversation"),
            ("Ctrl+Shift+N", "Open a project folder"),
            ("Ctrl+K", "Go to an agent"),
            ("Ctrl+Tab / Alt+↓", "Next agent"),
            ("Ctrl+Shift+Tab / Alt+↑", "Previous agent"),
            ("Ctrl+1…9", "Agent by its place in the sidebar"),
            ("Ctrl+Shift+T", "Reopen the last closed agent"),
            ("F2", "Rename the agent (or the project, on its page)"),
            ("Space", "Peek at the agent of the sidebar row: its last reply, and a reply to it"),
            ("Ctrl+W", "Rest the agent: suspended, out of Open, still in its project"),
            ("Ctrl+Shift+W", "Remove the agent: stopped, out of its project, reopenable from its page"),
            ("Alt+Shift+↑ / Alt+Shift+↓", "Move the agent up or down"),
        ],
    ),
    (
        "Notes (while Notes is on)",
        &[
            ("Ctrl+Shift+M", "The Notes view, and back to the agents"),
            ("Ctrl+N", "New chat (in the Notes view)"),
            ("Alt+↑ / Alt+↓", "Previous or next chat (in the Notes view)"),
            ("Ctrl+E", "Topics and history panel (in the Notes view)"),
        ],
    ),
    (
        "Chat",
        &[
            ("Enter", "Send (while Claude works: queued for when it finishes)"),
            ("Ctrl+Enter", "Send now, into the running turn (the queue too)"),
            ("Shift+Enter", "New line"),
            ("↑ / ↓", "Earlier messages you sent"),
            ("Esc", "Stop the turn (or a ! command)"),
            ("Ctrl+F", "Find in the conversation"),
            ("Page Up / Page Down", "Scroll the conversation"),
            ("Ctrl+↑ / Ctrl+↓", "Your previous / next message"),
            ("F8 / Shift+F8", "The next / previous question or failure"),
            ("Ctrl+Home / Ctrl+End", "Top / latest"),
            ("Ctrl+V", "Paste an image"),
            ("/clear", "A fresh conversation here"),
            ("Shift+Tab", "Next permission mode"),
            ("@", "Mention a file"),
            ("/", "Claude Code's commands"),
            ("!", "Run a command; its output goes to Claude when it ends"),
            ("Ctrl+C", "Copy the text selected in the chat"),
            ("Ctrl+L", "Back to the input"),
        ],
    ),
    (
        "Questions and permissions",
        &[
            ("1…9 (input empty)", "Pick an option"),
            ("Alt+1…9", "Pick an option while typing"),
            ("Alt+Y", "Allow"),
            ("Alt+N", "Deny"),
            ("Alt+Enter", "Send the answers to Claude's question"),
            ("Ctrl+I", "Questions from every agent"),
            ("Tab / Shift+Tab (inbox)", "Needs you, Finished, All"),
            ("Alt+S (inbox)", "Snooze it until it has news"),
        ],
    ),
    (
        "Split view",
        &[
            ("Ctrl+\\", "The previous agent beside this one, or back to one"),
            ("Ctrl+B A", "Another agent beside, up to four"),
            ("Ctrl+B Q", "Close the focused pane"),
            ("Alt+← / Alt+→", "The pane before / after"),
        ],
    ),
    (
        "Tray and terminals",
        &[
            ("Ctrl+`", "Scratch terminal"),
            ("Ctrl+J", "Run a command in the tray"),
            ("Ctrl+Shift+J", "Peek at the newest job"),
            ("Ctrl+Shift+X", "Clear finished jobs"),
            ("Ctrl+Shift+C / Ctrl+Shift+V", "Copy / paste in a terminal"),
        ],
    ),
    (
        "Files",
        &[
            ("Ctrl+P", "Find a file in the project"),
            ("Ctrl+E", "Files panel"),
            ("Ctrl+O", "Open a file"),
            ("Ctrl+S", "Save (in the editor)"),
            ("Ctrl+F (in the editor)", "Find in the file"),
            ("Ctrl+Shift+O", "Open the file in another editor (Settings → Advanced)"),
        ],
    ),
    (
        "Widgets panel",
        &[
            ("Enter / Space", "Fold or unfold the box (on its header)"),
            ("← / →", "Fold / unfold the box"),
            ("Ctrl+Shift+← / →", "Fold / unfold every box"),
        ],
    ),
    (
        "Ctrl+B, then (herdr's letters)",
        &[
            ("V", "Split"),
            ("H / L", "Pane before / after"),
            ("A / Q", "Add a pane / close it"),
            ("J / K", "Next / previous agent"),
            ("C", "New agent"),
            ("X", "Remove the agent"),
            ("Z", "Zoom"),
            ("B", "Sidebar"),
            (".", "Calm mode: one agent, the rest only when they need you"),
            ("D", "Send what runs to the background"),
            ("F", "Files"),
            ("T", "Scratch terminal"),
            ("R", "Run a command"),
            ("G", "Find a file"),
            ("S", "Go to an agent"),
            ("I", "Questions"),
            ("M", "Notes view"),
        ],
    ),
    (
        "App",
        &[
            ("Ctrl+,", "Settings"),
            ("Ctrl+/", "This cheatsheet"),
            ("Ctrl+= / Ctrl+-", "Bigger / smaller text"),
            ("Ctrl+0", "Normal text size"),
        ],
    ),
];
