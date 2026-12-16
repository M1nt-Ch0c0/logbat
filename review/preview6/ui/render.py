"""Build the README artwork and short film using the actual client and measured results."""
import argparse
import base64
import json
import re
import shutil
import statistics
import subprocess
import tempfile
import wave
from pathlib import Path

import numpy as np
from playwright.sync_api import sync_playwright

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
FPS = 24
SECONDS = 30


def score(path):
    """A short original loop of soft electric piano and bell tones."""
    rate = 44100
    mix = np.zeros(rate * SECONDS)

    def note(at, midi, decay, level):
        i = round(at * rate)
        samples = mix[i:i + int(3 * decay * rate)]
        t = np.arange(len(samples)) / rate
        phase = 2 * np.pi * 440 * 2 ** ((midi - 69) / 12) * t
        envelope = (1 - np.exp(-100 * t)) * np.exp(-t / decay)
        tone = np.sin(phase) + .23 * np.sin(2 * phase) + .10 * np.sin(3.01 * phase)
        samples += level * tone * envelope * np.minimum(1, (len(t) / rate - t) * 20)

    chords = [(41, 57, 60, 64, 67), (40, 55, 59, 64, 67),
              (38, 53, 57, 60, 64), (36, 52, 55, 59, 62)]
    for n in range(12):
        chord = chords[n % 4]
        for i, pitch in enumerate(chord):
            note(2.5 * n + .052 * i, pitch, 1.02, .08 if i else .16)
        for i, key in enumerate([3, 2, 4] if n % 2 == 0 else [4, 2, 1]):
            if n < 11:
                note(2.5 * n + [.625, 1.25, 1.5625][i], chord[key] + 12, .36, .065)
    note(27.9, 72, .8, .1)
    mix[-rate:] *= np.linspace(1, 0, rate)
    with wave.open(str(path), 'wb') as f:
        f.setparams((1, 2, rate, 0, 'NONE', ''))
        f.writeframes((mix * 23000).astype('<i2').tobytes())


def assets(shots):
    def uri(fmt, data):
        return 'data:image/' + fmt + ';base64,' + base64.b64encode(data).decode()

    html = (ROOT / 'client/index.html').read_text()
    logo = re.search(r'<svg viewBox="0 0 40 30".*?</svg>', html, re.S)[0]
    art = re.search(r'<svg class="landscape".*?</svg>', html, re.S)[0]
    split = re.search(r'<path\s+class="trail"', art).start()
    pieces = {'logo': logo, 'lake': art[:split] + '</svg>',
              'bat': art[:art.index('<defs>')] + art[split:]}
    media = {}
    for name, svg in pieces.items():
        size = 'width="400" height="300"' if name == 'logo' else 'width="1620" height="690"'
        svg = svg.replace('<svg ', f'<svg xmlns="http://www.w3.org/2000/svg" {size} ', 1)
        svg = svg.replace('currentColor', '#16786f').replace('var(--bg)', '#f7fbfb')
        media[name] = uri('svg+xml', svg.encode())
    for path in shots.glob('*.png'):
        media[path.stem] = uri('png', path.read_bytes())
    rows = [json.loads(line) for line in (HERE / 'gui-pairs.jsonl').read_text().splitlines()]
    values = [[statistics.median(item['first_matching_capture_ms']
                                 for row in rows if row['engine'] == engine
                                 for item in row['metrics'] if item['stage'] == stage)
               for engine in ('logbat', 'reference')] for stage in ('open', 'filter')]
    return dict(media=media, values=values, points=json.loads((shots / 'points.json').read_text()))


def render(page, shots, out, temp, stills):
    shutil.copyfile(shots / 'context.png', out / 'context.png')
    page.add_script_tag(path=HERE / 'story.js')
    page.evaluate('setup', assets(shots))

    def frame(**params):
        return base64.b64decode(page.evaluate('render', params))

    for name in ['hero', 'chart']:
        (out / f'{name}.png').write_bytes(frame(still=name))
    if stills:
        return
    audio = temp / 'piano.wav'
    score(audio)
    movie = out / 'logbat.mp4'
    ffmpeg = ['ffmpeg', '-y', '-loglevel', 'error']
    with subprocess.Popen(ffmpeg + [
        '-f', 'image2pipe', '-vcodec', 'mjpeg', '-framerate', str(FPS), '-i', '-',
        '-i', str(audio), '-c:v', 'libx264', '-threads', '3', '-preset', 'fast',
        '-crf', '15', '-pix_fmt', 'yuv420p', '-c:a', 'aac', '-b:a', '128k',
        '-movflags', '+faststart', str(movie)], stdin=subprocess.PIPE) as proc:
        for i in range(FPS * SECONDS):
            proc.stdin.write(frame(t=i / FPS))
    if proc.returncode:
        raise RuntimeError('FFmpeg encoding failed')
    subprocess.run(ffmpeg + [
        '-ss', '3.3', '-t', '23.15', '-i', str(movie), '-filter_complex',
        'fps=8,scale=864:-1:flags=lanczos,split[a][b];[a]palettegen[p];'
        '[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle',
        '-loop', '0', str(out / 'workflow.gif')], check=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('shots', type=Path)
    parser.add_argument('--out', type=Path, default=ROOT / 'docs/media')
    parser.add_argument('--stills', action='store_true')
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    with sync_playwright() as pw, tempfile.TemporaryDirectory() as tmp:
        browser = pw.chromium.launch(executable_path=shutil.which('chromium'))
        render(browser.new_page(), args.shots, args.out, Path(tmp), args.stills)
        browser.close()
