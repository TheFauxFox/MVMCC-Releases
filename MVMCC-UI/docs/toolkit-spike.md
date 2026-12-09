# Toolkit spike

Iced 0.14 is the UI toolkit. The window uses the tiny-skia software renderer.

| Check | Result |
| --- | --- |
| Per-span colour, bold, italic, strikethrough | Cyan `玩家`, green bold `Steve`, emoji, red italic strikethrough `obsolete`. |
| Hover tooltip on one span | Hovering the gold underlined `spawn` shows "Suggests /spawn". Clicking it writes `/spawn` into the input. The tooltip is its own widget beside the paragraph. |
| 10k lines | The list was 10,000 lines tall and only drew the lines on screen. The scrollbar reached line 5229. Append went from 10,000 to 10,001. |
| CJK, emoji, multi-line copy | Dragging selects whole lines. Copy of lines 5-10 pasted with `玩家` and `🗡️` intact. IME composition was not tried. |
| Idle CPU | Task Manager showed `mvmcc-ui.exe` at 0.3% CPU and 6.7 MB while the window was idle. |

A release build waits until the window can join a server through Core.
