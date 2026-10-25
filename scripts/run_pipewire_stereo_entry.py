#!/usr/bin/env python3
"""Private graph -> actual paired Node entry -> shared Android Rust receive job.

Disposable hosted software proof only. No physical device, Android AudioTrack,
user PipeWire server, user credentials, audibility or Route Active claim.
"""
import argparse
import os
from pathlib import Path
import signal
import sys
import tempfile
import time

from run_pipewire_capture import (
    CaptureHarness, SOURCE, capture_nodes, capture_process_id, parse_pipewire_version,
    pipewire_binary_identity, select_capture, source_process_id, verify_capture_removed,
    verify_stereo,
)
from run_pipewire_loopback import graph_fingerprint, interrupted
from run_pipewire_secure_stereo import FORMAT, integer, strict_json

SCENARIOS = ('waveform', 'partial_ack', 'stop', 'backpressure')
TEST = 'hosted_bilateral_stereo_entry_media'
PREFIX = '.capyio-stereo-entry-'
MARKER = '.capyio-stereo-entry'
MARKER_CONTENT = 'capyio-hosted-stereo-entry-v1\n'
COMMON = {'version', 'scenario', 'stage', 'format', 'surface', 'owner_pid', 'node_pid'}
BOUND_FIELDS = {'helper_pid', 'route_state', 'control_generation', 'job_generation',
                'records_admitted', 'pcm_bytes_accepted'}
TRUE_FIELDS = {'copied_without_ack_checked', 'leases_released', 'node_reaped',
               'helper_reaped', 'worker_reaped', 'post_stop_unchanged', 'authority_unexpired'}
COUNTERS = {'records_admitted', 'records_accepted', 'pcm_bytes_accepted', 'actual_sink_bytes',
            'read_permits', 'pcm_bytes_copied', 'acknowledgements', 'busy_ack_retries',
            'partial_writes', 'source_packets_sent', 'source_packets_captured',
            'source_bytes_read', 'source_transport_bytes_sent'}
RESULT_FIELDS = {'helper_pid', 'route_state', 'terminal_cause', 'node_success', 'job_state',
                 'control_generation', 'job_generation', 'source_terminal_cause', 'withheld_ack_failed'}


def identity(value, scenario, stage, owner_pid, node_pid=None):
    if (scenario not in SCENARIOS or value.get('scenario') != scenario
            or type(value.get('version')) is not int or value['version'] != 1
            or value.get('stage') != stage or value.get('format') != FORMAT
            or value.get('surface') != 'explicit_node_bilateral_entry'
            or integer(value.get('owner_pid'), 2) != owner_pid):
        raise ValueError('explicit entry evidence identity mismatch')
    node = integer(value.get('node_pid'), 2)
    if node == owner_pid or (node_pid is not None and node != node_pid):
        raise ValueError('exact distinct Node identity required')
    return node


def validate_pending(value, scenario, stage, owner_pid, node_pid=None):
    identity(value, scenario, stage, owner_pid, node_pid)
    if (stage not in ('before_source', 'before_sink')
            or set(value) != COMMON | {'helper_absent', 'lease_count', 'pcm_bytes_accepted'}
            or value['helper_absent'] is not True
            or integer(value['lease_count']) != 0
            or integer(value['pcm_bytes_accepted']) != 0):
        raise ValueError('entry capture preceded independent consent')
    return value


def validate_bound(value, scenario, owner_pid, node_pid=None):
    node = identity(value, scenario, 'bound', owner_pid, node_pid)
    if set(value) != COMMON | BOUND_FIELDS:
        raise ValueError('unexpected entry bound evidence fields')
    if integer(value['helper_pid'], 2) in (owner_pid, node):
        raise ValueError('capture helper must be a separate Node child')
    if (value['route_state'] != 'Starting'
            or integer(value['control_generation'], 1) != 1
            or integer(value['job_generation'], 1) != 1
            or integer(value['records_admitted']) != 0
            or integer(value['pcm_bytes_accepted']) != 0):
        raise ValueError('exact original pre-read Bound state required')
    return value


def validate_pcm_enabled(value, scenario, owner_pid, bound):
    validate_bound(bound, scenario, owner_pid)
    identity(value, scenario, 'pcm_enabled', owner_pid, bound['node_pid'])
    if (set(value) != COMMON | {'helper_pid', 'records_admitted', 'pcm_bytes_accepted'}
            or integer(value['helper_pid'], 2) != bound['helper_pid']
            or integer(value['records_admitted']) != 0
            or integer(value['pcm_bytes_accepted']) != 0):
        raise ValueError('entry enable preceded graph verification or changed helper')
    return value


def validate_result(value, scenario, owner_pid, bound):
    validate_bound(bound, scenario, owner_pid)
    identity(value, scenario, 'stopped', owner_pid, bound['node_pid'])
    if set(value) != COMMON | RESULT_FIELDS | TRUE_FIELDS | COUNTERS:
        raise ValueError('unexpected entry result fields')
    if (integer(value['helper_pid'], 2) != bound['helper_pid'] or value['route_state'] != 'Starting'
            or integer(value['control_generation'], 1) != bound['control_generation']
            or integer(value['job_generation'], 1) != bound['job_generation']):
        raise ValueError('entry helper changed or unproven Active claim')
    pressure = scenario == 'backpressure'
    if (value['terminal_cause'] != ('withheld_ack_failure' if pressure else 'local_stop')
            or type(value['node_success']) is not bool
            or type(value['job_state']) is not int
            or value['job_state'] not in ((2,) if pressure else (2, 3))
            or value['withheld_ack_failed'] is not pressure
            or not isinstance(value['source_terminal_cause'], str)
            or not 1 <= len(value['source_terminal_cause']) <= 64
            or any(c not in 'abcdefghijklmnopqrstuvwxyz_' for c in value['source_terminal_cause'])
            or (not pressure and (value['node_success'] is not True
                                  or value['source_terminal_cause'] != 'local_stop'))):
        raise ValueError('requested terminal outcome not established')
    if any(value[field] is not True for field in TRUE_FIELDS):
        raise ValueError('entry actual acknowledgement or owned cleanup incomplete')
    for field in COUNTERS:
        integer(value[field])
    accepted = value['records_accepted']
    minimum = 600 if scenario in ('waveform', 'partial_ack') else 5
    if (not minimum <= accepted <= value['records_admitted'] <= value['source_packets_sent'] + 1
            or value['source_packets_sent'] > value['source_packets_captured']
            or not value['source_packets_captured'] * 1920 <= value['source_bytes_read']
                    < (value['source_packets_captured'] + 1) * 1920
            or value['source_transport_bytes_sent'] != value['source_packets_sent'] * 2128
            or value['pcm_bytes_accepted'] != accepted * 1920
            or value['actual_sink_bytes'] != value['pcm_bytes_accepted']):
        raise ValueError('entry captured, sent and accepted PCM accounting differs')
    if scenario == 'partial_ack':
        permits, copied, acks, partial = 2 * accepted, 2880 * accepted, 2 * accepted, accepted
    else:
        permits = accepted + int(pressure)
        copied, acks, partial = 1920 * permits, accepted, 0
    if (value['read_permits'] != permits or value['pcm_bytes_copied'] != copied
            or value['acknowledgements'] != acks or value['partial_writes'] != partial):
        raise ValueError('entry exact copy/write/ACK continuation not established')
    if pressure and value['records_admitted'] != accepted + 1:
        raise ValueError('backpressure must retain exactly one unacknowledged record')
    return value


def verify_execution(raw):
    if (f'test {TEST} ... ok' not in raw
            or 'test result: ok. 1 passed; 0 failed; 0 ignored;' not in raw):
        raise ValueError('exact entry graph case must execute, not list or skip')


def verify_node_process(node_pid, fixture_pid, fixture):
    process = Path('/proc', str(node_pid))
    status = dict(line.split(':', 1) for line in (process / 'status').read_text().splitlines()
                  if ':' in line)
    args = (process / 'cmdline').read_bytes().rstrip(b'\0').split(b'\0')
    executable = (process / 'exe').resolve(strict=True)
    # cargo integration fixtures live in target/<profile>/deps, while the actual
    # Node binary is target/<profile>/capyio-node. Never accept a similarly named helper.
    expected = fixture.parent.parent / 'capyio-node'
    if (int(status['PPid']) != fixture_pid or executable != expected.resolve(strict=True)
            or args.count(b'linux-capture') != 1 or args.count(b'--trusted-lab') != 1
            or args.count(b'--pairing-state') != 1):
        raise ValueError('actual paired Node entry is not the direct owned child')


class StereoEntryHarness(CaptureHarness):
    def __init__(self, root, scenario):
        if scenario not in SCENARIOS:
            raise ValueError('explicit entry scenario required')
        super().__init__(root, 'waveform')
        self.entry_scenario = scenario
        self.env.update(CAPYIO_STEREO_ENTRY_HOSTED='1', CAPYIO_STEREO_ENTRY_SCENARIO=scenario)

    def evidence(self, producer, stage):
        self.wait_checkpoint(producer, PREFIX + stage + '.json')
        with (self.root / (PREFIX + stage + '.json')).open('rb') as stream:
            return strict_json(stream.read(8193))

    def checkpoint(self, name):
        path = self.root / (PREFIX + name)
        temporary = path.with_suffix('.tmp')
        temporary.write_text(MARKER_CONTENT)
        temporary.replace(path)

    def run_entry(self, fixture):
        scenario = self.entry_scenario
        binary = Path('/usr/bin/pw-cat')
        self.pipewire_identity = pipewire_binary_identity(binary)
        self.pipewire_version = parse_pipewire_version(self.command([str(binary), '--version']))
        if pipewire_binary_identity(binary) != self.pipewire_identity:
            raise ValueError('PipeWire binary changed during version probe')
        (self.root / MARKER).write_text(MARKER_CONTENT)
        daemon = self.prepare_daemon()
        source = self.start_source()
        producer = self.spawn([str(fixture), '--ignored', '--exact', TEST,
                               '--nocapture', '--test-threads=1'], 'producer')
        self.diagnostic_processes = {'daemon': daemon.pid, 'source': source.pid,
                                     'fixture': producer.pid}
        node_pid = None
        for stage, checked in (('before_source', 'source_checked'), ('before_sink', 'sink_checked')):
            value = validate_pending(self.evidence(producer, stage), scenario, stage,
                                     producer.pid, node_pid)
            node_pid = value['node_pid']
            verify_node_process(node_pid, producer.pid, fixture)
            self.diagnostic_processes['owner'] = node_pid
            for _ in range(2):
                if capture_nodes(self.dump()):
                    raise ValueError('capture graph appeared before bilateral approval')
                time.sleep(.05)
            self.checkpoint(checked)
        bound = validate_bound(self.evidence(producer, 'bound'), scenario, producer.pid, node_pid)
        verify_node_process(node_pid, producer.pid, fixture)
        ready = time.monotonic() + 5
        objects = []
        while True:
            self.check()
            if any(child.poll() is not None for child in (daemon, source, producer)):
                self.report_graph_failure(objects)
                raise ValueError('entry exited before private graph readiness')
            objects = self.dump()
            try:
                capture, links = select_capture(objects)
                break
            except ValueError:
                if time.monotonic() >= ready:
                    self.report_graph_failure(objects)
                    raise
                time.sleep(.01)
        helper = capture_process_id(objects, capture, node_pid,
                                    self.pipewire_version, self.pipewire_identity)
        if helper != bound['helper_pid']:
            raise ValueError('capture graph helper differs from authenticated entry helper')
        app = next(item for item in objects if item.get('type') == 'PipeWire:Interface:Node'
                   and item.get('info', {}).get('props', {}).get('node.name') == SOURCE)
        if source_process_id(objects, app, {'node_name': SOURCE}) != source.pid:
            raise ValueError('waveform is not from the independent synthetic source')
        fingerprint = graph_fingerprint(objects)
        own_ids = {capture['id']} | {target for _, target in links}
        owned = {key: value for key, value in fingerprint.items() if key in own_ids}
        unrelated = {key: value for key, value in fingerprint.items() if key not in own_ids}
        self.checkpoint('sink_ready')
        validate_pcm_enabled(self.evidence(producer, 'pcm_enabled'), scenario, producer.pid, bound)
        for output, target in links:
            self.command(['/usr/bin/pw-link', str(output), str(target)])
        actual_links = [item for item in self.dump() if item.get('type') == 'PipeWire:Interface:Link']
        if (len(actual_links) != 2 or {(item.get('info', {}).get('output-port-id'),
              item.get('info', {}).get('input-port-id')) for item in actual_links} != set(links)):
            raise ValueError('entry graph requires only the two exact stereo links')
        owned.update(graph_fingerprint(actual_links))
        self.checkpoint('links_ready')
        result = validate_result(self.evidence(producer, 'stopped'), scenario, producer.pid, bound)
        if any(Path('/proc', str(pid)).exists() for pid in (helper, node_pid)):
            raise ValueError('entry Node or helper was not reaped')
        end = time.monotonic() + .35
        while time.monotonic() < end:
            verify_capture_removed(self.dump(), owned, unrelated)
            self.check()
            time.sleep(.02)
        pcm = self.root / 'received-stereo-entry.pcm'
        if pcm.stat().st_size != result['actual_sink_bytes']:
            raise ValueError('independent PCM output differs from worker-confirmed bytes')
        if scenario in ('waveform', 'partial_ack'):
            verify_stereo(pcm.read_bytes())
        self.checkpoint('stop_checked')
        while producer.poll() is None:
            self.check()
            time.sleep(.01)
        if producer.returncode:
            raise ValueError('entry fixture failed')
        verify_execution((self.root / 'producer.out').read_text())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--hosted-pipewire-stereo-entry', action='store_true', required=True)
    parser.add_argument('--disposable-cloud', action='store_true',
                        help='explicitly use only this disposable cloud private synthetic graph')
    parser.add_argument('--fixture', required=True, type=Path)
    parser.add_argument('--scenario', choices=SCENARIOS, required=True)
    args = parser.parse_args()
    if os.environ.get('GITHUB_ACTIONS') != 'true' and not args.disposable_cloud:
        parser.error('requires hosted CI or explicit --disposable-cloud private synthetic mode')
    for tool in ('pipewire', 'pw-cat', 'pw-dump', 'pw-link'):
        if not os.access('/usr/bin/' + tool, os.X_OK):
            parser.error('required official PipeWire tool absent; no installation fallback')
    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGINT, interrupted)
    with tempfile.TemporaryDirectory(prefix='capyio-stereo-entry-') as directory:
        harness = StereoEntryHarness(Path(directory), args.scenario)
        try:
            harness.run_entry(args.fixture.resolve(strict=True))
        except Exception:
            for name in ('daemon.err', 'producer.err', 'source.err', 'command.err'):
                path = Path(directory) / name
                if path.is_file():
                    with path.open('rb') as stream:
                        print(name + ': ' + stream.read(4096).decode('utf-8', errors='replace'),
                              file=sys.stderr)
            raise
        finally:
            signal.signal(signal.SIGTERM, signal.SIG_IGN)
            signal.signal(signal.SIGINT, signal.SIG_IGN)
            harness.close()
    print(f'capyio_pipewire_stereo_entry=passed scenario={args.scenario}'
          ' actual_node=true paired_store=true bilateral_consent=true pinned_tls=true'
          ' shared_runtime=true actual_ack=true simulated_sink=true route_starting=true cleanup=true')


if __name__ == '__main__':
    main()
