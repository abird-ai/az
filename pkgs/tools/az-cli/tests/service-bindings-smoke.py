#!/usr/bin/env python3
"""Run a supplied real AZ binary, no Nix/SSH/agent or persistent state."""
import argparse
import json
from pathlib import Path
import subprocess
import sys
import tempfile

p = argparse.ArgumentParser()
p.add_argument('binary', type=Path)
p.add_argument('--scratch', type=Path, required=True, help='existing parent of the disposable fixture')
a = p.parse_args()
binary = str(a.binary.resolve(strict=True))
with tempfile.TemporaryDirectory(dir=a.scratch.resolve()) as tmp:
    d = Path(tmp)
    repo = d / 'repo'
    for marker in ('flake.nix', 'pkgs/manifest.nix', 'hosts/default.nix', 'hosts/nixbot.nix', 'data/secrets/default.nix'):
        f = repo / marker
        f.parent.mkdir(parents=True, exist_ok=True)
        f.write_text('{}')
    nested = repo / 'pkgs'
    env = {'HOME': tmp, 'PATH': str(Path(sys.executable).parent), 'TMPDIR': tmp,
           'XDG_CACHE_HOME': tmp, 'XDG_STATE_HOME': tmp, 'XDG_CONFIG_HOME': tmp, 'XDG_DATA_HOME': tmp,
           'NO_COLOR': '1', 'LANG': 'C'}
    def program(name, body):
        path = d / name
        path.write_text(f'#!{sys.executable}\nimport sys, json\nfrom pathlib import Path\nd = Path(__file__).parent\n' + body)
        path.chmod(0o755)
        return str(path)
    nix = program('nix', '''
args = sys.argv[1:]
with (d/'nix.log').open('a') as f: print(json.dumps(args), file=f)
if (d/'fail-nix').exists(): sys.exit(43)
if '.#az' in args and 'serviceBindingsFor' in args[args.index('--apply')+1]:
    expr = args[args.index('--apply')+1]
    request = json.loads(json.loads(expr.split('manager.serviceBindingsFor (builtins.fromJSON ', 1)[1].split(') else throw ', 1)[0]))
    assert request['services'] == ['mail']
    host = request['host'] or 'default'
    placement = None if request['host'] else dict(stack='prod',scope='prod',owner='org',stable=True)
    result = [dict(service='mail',placement=placement,binding=dict(kind='host',host=host,
        host_resource='host:'+host,resource='service:'+host+'-mail'),destination=None)]
else: sys.exit(44)
print(json.dumps(result))
''')
    agent = program('agent', '''
args = sys.argv[1:]
with (d/'agent.log').open('a') as f: print(json.dumps(args),file=f)
if 'logs' in args:
    print('{"entry":1}')
    print('{"entry":2}')
else: print(json.dumps({'argv':args}))
''')
    config = d / 'config.json'
    config.write_text(json.dumps(dict(schema_version=1, ssh=dict(program=str(d/'no-ssh')),
        hosts={h:dict(address=h,local=True,agent_program=agent,agent_prefix=[]) for h in ('target','default')})))
    def records(name):
        path = d / (name+'.log')
        return [json.loads(s) for s in path.read_text().splitlines()] if path.exists() else []
    def run(cwd, argv, *, ok=True, expected_agents=0, expected_evals=0):
        n0, a0 = len(records('nix')), len(records('agent'))
        cp = subprocess.run([binary,'--config',str(config),'--nix-program',nix,*argv], env=env,
                            cwd=cwd, capture_output=True, text=True, timeout=15)
        assert (cp.returncode == 0) == ok, (argv, cp.returncode, cp.stdout, cp.stderr)
        assert (len(records('nix'))-n0,len(records('agent'))-a0)==(expected_evals,expected_agents), (argv,cp.stderr,records('nix')[n0:],records('agent')[a0:])
        assert all(any('serviceBindingsFor' in arg for arg in args) for args in records('nix')[n0:])
        return cp
    status = ['--json','service','status','mail','--host','target']
    for cwd, name, evals in [(nested,'target-mail',1),(Path('/'),'mail',0)]:
        # Outside CWD is read-only; all config, programs and writes stay in tmp.
        res = run(cwd,status,expected_agents=1,expected_evals=evals)
        expected = ['--json','resource','status','--resource','service:'+name]
        assert records('agent')[-1] == expected and json.loads(res.stdout) == {'argv':expected}
        dry = run(cwd,['--json','service','stop','mail','--host','target','--dry-run'], expected_evals=evals)
        assert json.loads(dry.stdout) == dict(dry_run=True,kind='service',operation='stop',target=dict(kind='resource',host='target',resource='service:'+name))
        raw = run(cwd,['--json','resource','stop','target','service:'+name,'--dry'])
        assert json.loads(raw.stdout) == dict(dry_run=True,kind='resource',operation='stop',host='target',resource='service:'+name)
        logs = run(cwd,['service','logs','mail','--host','target','--lines','2','--output','json'],expected_agents=1,expected_evals=evals)
        assert logs.stdout == '{"entry":1}\n{"entry":2}\n'
        assert records('agent')[-1] == ['logs','--resource','service:'+name,'--lines','2','--output','json']
    placed = run(nested,['--json','service','status','mail'],expected_agents=1,expected_evals=1)
    assert json.loads(placed.stdout)['argv'][-1] == 'service:default-mail'
    run(nested,['service','stop','mail','--host','target','--dry','--execute'],ok=False)
    run(Path('/'),['--repo-root',str(d/'absent'),*status],ok=False)
    (d/'fail-nix').touch()
    run(nested,status,ok=False,expected_evals=1)
    # A recognized but invalid checkout is not standalone.
    original = config.read_text()
    config.write_text('invalid JSON')
    rejected = run(nested,status,ok=False,expected_evals=1)
    assert 'Nix installable evaluation failed' in rejected.stdout + rejected.stderr
    config.write_text(original)
    (repo/'hosts/default.nix').unlink()
    run(nested,status,ok=False)
    print('AZ service subprocess checks passed')
