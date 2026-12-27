"""run_test.py --le-sink: the LE Audio unicast sink tool (developer mode) end
to end.

BlueCaster as the LE Audio sink (peripheral) and a second BlueCaster as the
source (central) on the emulator's virtual link (emu_le_audio_sink.py
--le-sink): the source scans, pairs, configures the sink's PACS / ASCS, sets
up the CIS and streams the test tone; the sink decodes LC3 into a WAV file
(bluecaster-core --cli --le-audio-sink --sink-output).

Cases:
  stereo     default media preset (48_6_2: 48 kHz, 10 ms, 155 octets, one
             2-channel ASE, one CIS): the WAV carries the tone on both
             channels for the whole stream
  stereo-2   the same with 48_2_1 (100 octets), the preset the source's
             --le-preset names
"""

import os
import re
import shutil
import subprocess
import time

SINK_ADDRESS = '00:A2:D0:00:00:11'
TOTALS = re.compile(
    r'le sink: totals: LC3 (\d+) Hz, (\d+) packets, (\d+) bytes, (\d+) dropped, (\d+) frames, '
    r'(\d+) concealed, (\d+) errors')
CASES = ['stereo', 'stereo-2']
# The source's --le-preset (None: its default, 48_6_2)
PRESETS = {'stereo': None, 'stereo-2': '48_2_1'}


def rms(samples):
    if not samples:
        return 0.0
    return (sum(x * x for x in samples) / len(samples)) ** 0.5


def run_case(rt, args, case, port):
    out = os.path.join(args.out, 'le-sink-' + case)
    shutil.rmtree(out, ignore_errors=True)
    os.makedirs(out)
    duration = max(args.duration, 4)
    sink_wav = os.path.join(out, 'sink.wav')
    emu = rt.start_sink(port, os.path.join(out, 'sink.pklg'), os.path.join(out, 'emu.log'),
                        'emu_le_audio_sink.py',
                        ['--le-sink', '--source-port', str(port + 1), '--log-level', 'INFO'])
    failures = []
    try:
        sink_env = dict(os.environ, BLUECASTER_CONFIG_DIR=os.path.join(out, 'sink-config'))
        source_env = dict(os.environ, BLUECASTER_CONFIG_DIR=os.path.join(out, 'source-config'))
        sink_cmd = [args.bluecaster, '--cli', '--hci-tcp', f'127.0.0.1:{port}', '--le-audio-sink',
                    '--sink-output', sink_wav, '--duration', str(duration + 4)]
        with open(os.path.join(out, 'sink.log'), 'w', encoding='utf-8', errors='replace') as sink_log:
            sink = subprocess.Popen(sink_cmd, stdout=sink_log, stderr=subprocess.STDOUT, env=sink_env)
            # Wait until the sink advertises (its first lines)
            deadline = time.time() + 20
            while time.time() < deadline:
                if os.path.exists(os.path.join(out, 'sink.log')):
                    with open(os.path.join(out, 'sink.log'), encoding='utf-8', errors='replace') as f:
                        if 'le sink: on' in f.read():
                            break
                time.sleep(0.1)
            source_cmd = [args.bluecaster, '--cli', '--hci-tcp', f'127.0.0.1:{port + 1}', '--le-audio',
                          '-d', SINK_ADDRESS, '--test-tone', '--duration', str(duration)]
            preset = PRESETS.get(case)
            if preset:
                source_cmd += ['--le-preset', preset]
            with open(os.path.join(out, 'source.log'), 'w', encoding='utf-8', errors='replace') as source_log:
                try:
                    src_rc = subprocess.run(source_cmd, stdout=source_log, stderr=subprocess.STDOUT,
                                            env=source_env, timeout=duration + 120).returncode
                except subprocess.TimeoutExpired:
                    src_rc = 'timeout'
            try:
                sink_rc = sink.wait(timeout=duration + 40)
            except subprocess.TimeoutExpired:
                sink.kill()
                sink_rc = 'timeout'
    finally:
        emu.terminate()
        emu.wait(10)
    if src_rc != 0:
        failures.append(f'the source exited with {src_rc} (see source.log)')
    if sink_rc != 0:
        failures.append(f'the sink exited with {sink_rc} (see sink.log)')
    sink_text = open(os.path.join(out, 'sink.log'), encoding='utf-8', errors='replace').read()
    m = TOTALS.search(sink_text)
    if not m:
        failures.append('no "le sink: totals" line in sink.log')
        return failures, ''
    rate, packets, _bytes, dropped, frames, concealed, errors = (int(x) for x in m.groups())
    if rate != 48000:
        failures.append(f'the sink reports LC3 {rate} Hz, expected 48000')
    if packets < duration * 50:
        failures.append(f'only {packets} SDUs received in {duration} s')
    if dropped or concealed or errors:
        failures.append(f'dropped {dropped}, concealed {concealed}, errors {errors}')
    if frames + 3 < packets:
        failures.append(f'{frames} frames decoded from {packets} SDUs')
    if not os.path.exists(sink_wav):
        failures.append('the sink wrote no WAV file')
        return failures, f'{packets} SDUs'
    wav_rate, channels = rt.read_wav(sink_wav)
    if wav_rate != 48000 or len(channels) != 2:
        failures.append(f'WAV is {wav_rate} Hz with {len(channels)} channel(s), expected 48000 Hz stereo')
    else:
        seconds = len(channels[0]) / float(wav_rate)
        if seconds < duration - 1.0:
            failures.append(f'WAV holds {seconds:.1f} s, expected about {duration} s')
        l_rms, r_rms = rms(channels[0]), rms(channels[1])
        if l_rms < 0.05 or r_rms < 0.05:
            failures.append(f'the WAV is silent (left rms {l_rms:.3f}, right rms {r_rms:.3f})')
        # The test tone is 1 kHz left and 1.5 kHz right: the channels differ
        if l_rms > 0.05 and r_rms > 0.05:
            diff = rms([a - b for a, b in zip(channels[0], channels[1])])
            if diff < 0.01:
                failures.append('left and right carry the same samples (expected 1 kHz / 1.5 kHz)')
    detail = f'{packets} SDUs, {frames} frames, {rate} Hz'
    return failures, detail


def main(rt, args):
    wanted = args.le_sink or CASES
    unknown = [c for c in wanted if c not in CASES]
    if unknown:
        raise SystemExit(f'Unknown LE sink case(s) {unknown}; known: {CASES}')

    def one(index, case):
        print(f'--- le sink {case} ...', flush=True)
        failures, detail = run_case(rt, args, case, args.base_port + 700 + 4 * index)
        rt.print_result(failures, detail)
        return case, failures

    rt.finish(rt.run_cases(args, wanted, one,
                           out_dir=lambda c: os.path.join(args.out, 'le-sink-' + c)),
              'LE sink cases', args)
