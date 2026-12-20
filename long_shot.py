"""H3 long takes. Frame counts include the 39-frame locked context."""
import re
from itertools import accumulate
from math import ceil

from render_runtime import LONG_WINDOW_FRAMES, LONG_WINDOW_HD_FRAMES, LONG_WINDOW_OVERLAP


def window_plan(frames, width, height):
    overlap = LONG_WINDOW_OVERLAP
    # Keep the window count and VRAM ceiling. A stride must span whole H3 blocks.
    cap = LONG_WINDOW_FRAMES if width * height <= 864 * 480 else LONG_WINDOW_HD_FRAMES
    blocks = (frames - overlap) // 17
    limit = (cap - overlap) // 17
    count = ceil(blocks / limit)
    tail = blocks - (count - 1) * limit
    stride = ceil(blocks / count) if tail * 2 < limit else limit
    window = stride * 17 + overlap
    ends = [window + i * stride * 17 for i in range(count - 1)] + [frames]
    return window, ends


# Dialogue, quotes, reference tags and decimal timestamps are indivisible.
BEAT = re.compile(r"""<d>.*?</d>|“[^”]*”|"[^"]*"|<[^>]+>|[。！？!?；;]+|[.]+(?=\s|$)|\n+""", re.S)


def beats(body):
    start = 0
    for token in BEAT.finditer(body):
        value = token.group()
        if value.startswith(('"', '“', '<')) and not value.startswith('<d>'):
            continue
        end = token.end()
        part = body[start:end].strip()
        if part:
            yield part
        start = end
    if body[start:].strip():
        yield body[start:].strip()


SPEAKER = re.compile(r'\(S\d+(?:\s*,\s*S\d+)*\)')
DIALOGUE = re.compile(r'<d>(.*?)</d>', re.S)


def action_units(body):
    # Keep an introduction such as "(S1) whispers.\n<d>..." with its line.
    parts = []
    for part in beats(body):
        if (parts and '<d>' in part and not SPEAKER.search(part)
                and SPEAKER.search(parts[-1]) and '<d>' not in parts[-1]):
            parts[-1] += ' ' + part
        else:
            parts.append(part)
    return parts


def beat_weight(part):
    # Long camera descriptions need less screen time per character than spoken lines.
    visual = re.sub(r'<[^>]+>|\(S[\d,S ]+\)', '', DIALOGUE.sub('', part))
    speech = re.sub(r'\[[^\]]+\]', '', ' '.join(DIALOGUE.findall(part)))
    # Approximate Mandarin syllables and space-delimited words separately.
    spoken = len(re.findall(r'[一-鿿]|[a-zA-Z0-9]+', speech))
    return max(1, min(160, len(visual)) + 10 * spoken)


def action_windows(ends):
    # Very short final HD windows finish motion without introducing a fresh line.
    return len(ends) - int(len(ends) > 1 and ends[-1] - ends[-2] < 51)


def distribute(body, ends):
    active = action_windows(ends)
    paragraphs = [p.strip() for p in re.split(r'\n\s*\n', body) if p.strip()]
    if (len(paragraphs) == active and
            all(p.count('<d>') == p.count('</d>') for p in paragraphs)
            and not any(p.startswith('<d>') and SPEAKER.search(prev.rsplit('</d>', 1)[-1])
                        for prev, p in zip(paragraphs, paragraphs[1:]))):
        return paragraphs + [''] * (len(ends) - active)
    parts = action_units(body)
    if not parts:
        return []
    chunks = [''] * len(ends)
    weights = list(accumulate(map(beat_weight, parts)))
    if len(parts) < active:
        # Spread sparse action in order. Keep the conclusion for the last usable window.
        for i, part in enumerate(parts):
            chunks[round(i * (active - 1) / max(1, len(parts) - 1))] = part
        return chunks
    start = 0
    for i, end in enumerate(ends[:active]):
        target = weights[-1] * end / ends[active - 1]
        last = len(parts) - (active - i - 1)
        stop = min(range(start + 1, last + 1), key=lambda n: abs(weights[n - 1] - target))
        chunks[i] = ' '.join(parts[start:stop])
        start = stop
    return chunks


def progressive_prompt(prompt, ends):
    if len(ends) == 1 or '||' in prompt:
        return prompt
    head, body, tail = '', prompt, ''
    field = re.search(r'(?im)^(?:detailed_description|integrated_multimodal_description)\s*:\s*', body)
    if field:
        head, body = body[:field.end()], body[field.end():]
    sound = re.search(r'(?im)^overall_soundscape\s*:', body)
    if sound:
        body, tail = body[:sound.start()], '\n\n' + body[sound.start():]
    shot = re.search(r'\[Shot 1\]', body)
    if shot and '<d>' not in body[:shot.start()]:
        head += body[:shot.end()] + ' '
        body = body[shot.end():]
    # A complete story in the summary can make later windows play the opening again.
    continuation = re.sub(r'(?ims)(^summary:\s*\[[^\]]+\]).*?(?=^retention_analysis:)',
                          r'\1 Continue the ongoing action in one uninterrupted take.\n\n', head)
    # Keep any already-timed multicamera script intact. Its timestamps are absolute.
    if re.search(r'\[Shot (?:[2-9]|\d{2,})\]', body):
        return prompt
    chunks = distribute(body, ends)
    if not chunks:
        return prompt
    result = []
    for i, chunk in enumerate(chunks):
        lead = ('Continue from the current pose and camera movement. Preserve faces, clothing, '
                'occupied hands, object positions and direction of travel. ' if i else '')
        if i and '<d>' in body:
            lead += 'Keep each speaker’s established voice, distance and level over continuous room tone. '
        action = chunk or 'Follow through on the ongoing movement as the framing evolves naturally.'
        result.append((continuation if i else head) + lead + action + tail)
    return ' || '.join(result)
