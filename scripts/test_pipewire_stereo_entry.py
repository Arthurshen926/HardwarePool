"""Pure new-entry evidence oracle tests; no processes, sockets or devices."""
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from run_pipewire_stereo_entry import (
    BOUND_FIELDS, COMMON, COUNTERS, FORMAT, MARKER_CONTENT, PREFIX, RESULT_FIELDS,
    SCENARIOS, TEST, TRUE_FIELDS, StereoEntryHarness, strict_json, validate_bound,
    validate_pending, validate_pcm_enabled, validate_result, verify_execution, verify_node_process, main,
)


def common(scenario, stage):
    return {'version': 1, 'scenario': scenario, 'stage': stage, 'format': FORMAT,
            'surface': 'explicit_node_bilateral_entry', 'owner_pid': 200, 'node_pid': 201}


def pending(scenario, stage):
    return common(scenario, stage) | {'helper_absent': True, 'lease_count': 0,
                                      'pcm_bytes_accepted': 0}


def bound(scenario):
    return common(scenario, 'bound') | {'helper_pid': 202, 'route_state': 'Starting',
        'control_generation': 1, 'job_generation': 1, 'records_admitted': 0,
        'pcm_bytes_accepted': 0}


def result(scenario):
    pressure = scenario == 'backpressure'
    records = 600 if scenario in ('waveform', 'partial_ack') else 5
    partial = scenario == 'partial_ack'
    permits = records * 2 if partial else records + int(pressure)
    return common(scenario, 'stopped') | {key: True for key in TRUE_FIELDS} | {
        'helper_pid': 202, 'route_state': 'Starting', 'control_generation': 1,
        'job_generation': 1, 'terminal_cause': 'withheld_ack_failure' if pressure else 'local_stop',
        'source_terminal_cause': 'media_closed' if pressure else 'local_stop',
        'node_success': not pressure, 'job_state': 2 if pressure else 3,
        'withheld_ack_failed': pressure,
        'records_admitted': records + int(pressure), 'records_accepted': records,
        'pcm_bytes_accepted': records * 1920, 'actual_sink_bytes': records * 1920,
        'read_permits': permits, 'pcm_bytes_copied': records * 2880 if partial else permits * 1920,
        'acknowledgements': 2 * records if partial else records, 'busy_ack_retries': 0,
        'partial_writes': records if partial else 0,
        'source_packets_sent': records + 1, 'source_packets_captured': records + 2,
        'source_bytes_read': (records + 2) * 1920,
        'source_transport_bytes_sent': (records + 1) * 2128,
    }


class StereoEntryEvidenceTests(unittest.TestCase):
    def test_exact_scenarios_and_surface_not_older_api(self):
        self.assertEqual(SCENARIOS, ('waveform', 'partial_ack', 'stop', 'backpressure'))
        for scenario in SCENARIOS:
            value = bound(scenario)
            self.assertEqual(set(value), COMMON | BOUND_FIELDS)
            validate_bound(value, scenario, 200, 201)
            validate_result(result(scenario), scenario, 200, value)
        for surface in ('reusable_rust_apis', 'shared_runtime_receive_job', 'AudioTrack'):
            with self.subTest(surface=surface), self.assertRaises(ValueError):
                validate_bound(bound('waveform') | {'surface': surface}, 'waveform', 200)

    def test_pending_requires_two_independent_empty_states(self):
        for stage in ('before_source', 'before_sink'):
            value = pending('stop', stage)
            validate_pending(value, 'stop', stage, 200, 201)
            for key, bad in [('helper_absent', False), ('lease_count', 1),
                             ('pcm_bytes_accepted', 1920), ('node_pid', 200),
                             ('node_pid', 203), ('lease_count', False), ('extra', 1)]:
                with self.subTest(stage=stage, key=key), self.assertRaises(ValueError):
                    validate_pending(value | {key: bad}, 'stop', stage, 200, 201)

    def test_bound_is_exact_new_generation_with_no_pcm_or_active_claim(self):
        for key, bad in [('helper_pid', 200), ('helper_pid', 201), ('helper_pid', True),
                         ('route_state', 'Active'), ('control_generation', 2),
                         ('job_generation', True), ('records_admitted', 1),
                         ('pcm_bytes_accepted', 1), ('extra', 1)]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                validate_bound(bound('stop') | {key: bad}, 'stop', 200, 201)

    def test_enable_never_changes_identity_or_claims_prior_pcm(self):
        value = common('stop', 'pcm_enabled') | {'helper_pid': 202,
            'records_admitted': 0, 'pcm_bytes_accepted': 0}
        validate_pcm_enabled(value, 'stop', 200, bound('stop'))
        for key, bad in [('helper_pid', 203), ('node_pid', 203),
                         ('records_admitted', 1), ('pcm_bytes_accepted', True), ('extra', 1)]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                validate_pcm_enabled(value | {key: bad}, 'stop', 200, bound('stop'))

    def test_result_has_exact_closed_fields_and_immutable_generations(self):
        value = result('stop')
        self.assertEqual(set(value), COMMON | RESULT_FIELDS | TRUE_FIELDS | COUNTERS)
        for key in value:
            bad = value.copy()
            del bad[key]
            with self.subTest(missing=key), self.assertRaises((ValueError, KeyError)):
                validate_result(bad, 'stop', 200, bound('stop'))
        for key, bad in [('helper_pid', 203), ('node_pid', 203), ('route_state', 'Active'),
                         ('control_generation', 2), ('job_generation', 2), ('extra', True)]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                validate_result(value | {key: bad}, 'stop', 200, bound('stop'))

    def test_terminal_failure_cannot_masquerade_as_success(self):
        for key, bad in [('node_success', False), ('node_success', 1),
                         ('terminal_cause', 'expired'), ('source_terminal_cause', 'expired'),
                         ('job_state', 4), ('job_state', True), ('withheld_ack_failed', True)]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                validate_result(result('stop') | {key: bad}, 'stop', 200, bound('stop'))
        # Peer/control retirement may fail the Sink after a successful local Node Stop.
        validate_result(result('stop') | {'job_state': 2}, 'stop', 200, bound('stop'))
        for field in TRUE_FIELDS:
            with self.subTest(field=field), self.assertRaises(ValueError):
                validate_result(result('stop') | {field: False}, 'stop', 200, bound('stop'))

    def test_source_counters_are_actual_stereo_wire_and_pcm(self):
        for key, bad in [('records_accepted', 0), ('records_admitted', 4),
                         ('source_packets_sent', 3), ('source_packets_captured', 4),
                         ('source_bytes_read', 7 * 1920 - 1),
                         ('source_bytes_read', 8 * 1920),
                         ('source_transport_bytes_sent', 6 * 1064),
                         ('pcm_bytes_accepted', 5 * 1920 + 4),
                         ('actual_sink_bytes', 5 * 1920 - 4)]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                validate_result(result('stop') | {key: bad}, 'stop', 200, bound('stop'))
        for key in COUNTERS:
            for bad in (-1, True, 1.0, 1 << 63):
                with self.subTest(key=key, bad=bad), self.assertRaises(ValueError):
                    validate_result(result('stop') | {key: bad}, 'stop', 200, bound('stop'))

    def test_partial_ack_requires_exact_two_writes_and_remaining_copy(self):
        for key in ('read_permits', 'pcm_bytes_copied', 'acknowledgements', 'partial_writes'):
            good = result('partial_ack')
            with self.subTest(key=key), self.assertRaises(ValueError):
                validate_result(good | {key: good[key] + 1}, 'partial_ack', 200, bound('partial_ack'))
        for scenario in ('waveform', 'partial_ack'):
            good = result(scenario)
            with self.subTest(scenario=scenario), self.assertRaises(ValueError):
                validate_result(good | {'records_accepted': 599}, scenario, 200, bound(scenario))

    def test_backpressure_is_one_copied_but_unwritten_unacked_record(self):
        good = result('backpressure')
        for key, bad in [('records_admitted', 5), ('records_admitted', 7),
                         ('read_permits', 5), ('acknowledgements', 6),
                         ('actual_sink_bytes', 6 * 1920), ('pcm_bytes_copied', 5 * 1920),
                         ('job_state', 3), ('withheld_ack_failed', False),
                         ('terminal_cause', 'sink_backpressure'), ('source_terminal_cause', ''),
                         ('source_terminal_cause', 'private/path'),
                         ('source_terminal_cause', 'x' * 65)]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                validate_result(good | {key: bad}, 'backpressure', 200, bound('backpressure'))
        # Source outcome is recorded, not inferred from Sink failure.
        validate_result(good | {'node_success': True, 'source_terminal_cause': 'peer_stop'},
                        'backpressure', 200, bound('backpressure'))

    def test_duplicate_and_oversize_json_rejected(self):
        for raw in (b'{"version":1,"version":1}', b'[]', b' ' * 8193):
            with self.subTest(raw=raw[:40]), self.assertRaises(ValueError):
                strict_json(raw)

    def test_must_execute_exact_case_not_compile_or_skip(self):
        good = f'test {TEST} ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored;'
        verify_execution(good)
        for bad in ('', f'{TEST}: test', good.replace('... ok', '... ignored'),
                    good.replace('1 passed', '0 passed'), good.replace('0 ignored', '1 ignored')):
            with self.subTest(raw=bad), self.assertRaises(ValueError):
                verify_execution(bad)

    def test_actual_node_is_exact_executable_direct_child_and_invocation(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixture = root / 'target/debug/deps/fixture'
            fixture.parent.mkdir(parents=True)
            fixture.write_text('test only')
            executable = fixture.parent.parent / 'capyio-node'
            executable.write_text('test only')
            process = root / 'proc/201'
            process.mkdir(parents=True)
            (process / 'status').write_text('Name: capyio-node\nPPid: 200\n')
            (process / 'exe').symlink_to(executable)
            good = b'capyio-node\0linux-capture\0--trusted-lab\0--pairing-state\0state\0'
            (process / 'cmdline').write_bytes(good)
            def routed_path(*args):
                return root.joinpath('proc', *args[1:]) if args[0] == '/proc' else Path(*args)
            with patch('run_pipewire_stereo_entry.Path', side_effect=routed_path):
                verify_node_process(201, 200, fixture)
                (process / 'status').write_text('PPid: 199\n')
                with self.assertRaises(ValueError):
                    verify_node_process(201, 200, fixture)
                (process / 'status').write_text('PPid: 200\n')
                for bad in (good.replace(b'linux-capture', b'linux-playback'),
                            good.replace(b'--trusted-lab', b'--other'),
                            good.replace(b'--pairing-state', b'--credential-file'),
                            good + b'linux-capture\0'):
                    (process / 'cmdline').write_bytes(bad)
                    with self.subTest(args=bad), self.assertRaises(ValueError):
                        verify_node_process(201, 200, fixture)
                (process / 'cmdline').write_bytes(good)
                other = root / 'different/capyio-node'
                other.parent.mkdir()
                other.write_text('test only')
                (process / 'exe').unlink()
                (process / 'exe').symlink_to(other)
                with self.assertRaises(ValueError):
                    verify_node_process(201, 200, fixture)

    def test_local_execution_requires_explicit_disposable_mode_and_tools(self):
        args = ['run_pipewire_stereo_entry.py', '--hosted-pipewire-stereo-entry',
                '--fixture', '/unused', '--scenario', 'waveform']
        with patch('run_pipewire_stereo_entry.os.environ', {}), \
                patch('sys.argv', args), patch('sys.stderr'), \
                patch('run_pipewire_stereo_entry.os.access') as access, \
                self.assertRaises(SystemExit) as stopped:
            main()
        self.assertEqual(stopped.exception.code, 2)
        access.assert_not_called()
        # Explicit mode is not permission to substitute tools or install anything.
        with patch('run_pipewire_stereo_entry.os.environ', {}), \
                patch('sys.argv', args + ['--disposable-cloud']), patch('sys.stderr'), \
                patch('run_pipewire_stereo_entry.os.access', return_value=False), \
                self.assertRaises(SystemExit) as stopped:
            main()
        self.assertEqual(stopped.exception.code, 2)

    def test_harness_has_separate_explicit_marker_and_modes(self):
        with patch('run_pipewire_stereo_entry.CaptureHarness.__init__',
                   lambda obj, root, scenario: setattr(obj, 'env', {})):
            for scenario in SCENARIOS:
                harness = StereoEntryHarness(Path('/unused'), scenario)
                self.assertEqual(harness.entry_scenario, scenario)
                self.assertEqual(harness.env, {'CAPYIO_STEREO_ENTRY_HOSTED': '1',
                    'CAPYIO_STEREO_ENTRY_SCENARIO': scenario})
            with self.assertRaises(ValueError):
                StereoEntryHarness(Path('/unused'), 'legacy')
        self.assertEqual(PREFIX, '.capyio-stereo-entry-')
        self.assertEqual(MARKER_CONTENT, 'capyio-hosted-stereo-entry-v1\n')


if __name__ == '__main__':
    unittest.main()
