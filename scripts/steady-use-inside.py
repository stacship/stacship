"""The people of scripts/steady-use.sh. Runs on the server, next to StacShip, and measures it as well.

Each project has five people with two devices each that watch their own notes. They read, write, change, sign in, upload files and
place orders, which an agent confirms. A schedule starts an agent every minute, and a till calls a webhook. Everything that was
confirmed is noted and compared every ten minutes: each row once, on every device, and never on someone else's.

Ubuntu's automatic updates also restart this program. Then it goes on where it was, and notes how long StacShip didn't answer. Only
what was confirmed since the last comparison is forgotten.

A Mac that sleeps stops its machines, too. Only hours in which it was awake count, and what fails while it wakes up is counted apart.

Usage: steady-use-inside.py <folder with projects.json> <hours>. Writes `state.json` every minute, and `end.json` at the end.
With `crowd` instead of hours, 1,000 devices watch for a moment, and it prints what they cost.
"""
import collections, glob, hashlib, hmac, http.client, json, os, random, secrets, ssl, subprocess, sys, threading, time, traceback
from urllib.parse import quote, urlsplit

folder, hours = sys.argv[1], 1 if sys.argv[2] == 'crowd' else float(sys.argv[2])
setup = json.load(open(f'{folder}/projects.json'))
host = urlsplit(setup['url']).netloc
# A real server has a certificate that everyone knows.
authority = f'{folder}/authority.pem'
context = ssl.create_default_context(cafile=authority if os.path.exists(authority) else None)
http.client._MAXHEADERS = 200
threading.stack_size(256 * 1024)
began, end = time.time(), time.time() + hours * 3600
over = threading.Event()          # nobody does anything any more
watched = threading.Event()       # nobody watches any more
lock = threading.Lock()
counts, problems, slowest = collections.Counter(), [], 0.0
times = []       # of requests, since the last sample
sleeps = []      # from when until when the computer slept
after_sleep = [] # what failed while it woke up: its clock is wrong for a moment, and connections are gone
beat = time.time()
samples = []
restarts = []    # when this program was started again, and how many seconds later it could go on
is_again = sys.argv[2] != 'crowd' and os.path.exists(f'{folder}/state.json') and not os.path.exists(f'{folder}/end.json')
if is_again:
    before = json.load(open(f'{folder}/state.json'))
    began, end, problems, after_sleep, sleeps, samples, restarts = (before[name] for name in ('began', 'end', 'problems', 'after_sleep', 'sleeps', 'samples', 'restarts'))
    counts.update(before['counts'])


def pulse():
    """Notices when the computer slept."""
    global beat, end
    while True:
        time.sleep(1)
        with lock:
            now = time.time()
            if now - beat > 20:
                sleeps.append((beat, now))
                end += now - beat
                counts['sleeps'] += 1
            beat = now


def slept_since(begin):
    return time.time() - beat > 20 or any(until > begin for _, until in sleeps)


def problem(what, detail=''):
    with lock:
        # Lost, foreign and doubled things are in capitals, or come from `compare`, which waits until all is awake.
        if not what.isupper() and slept_since(time.time() - 90):
            counts['while it woke up'] += 1
            if len(after_sleep) < 200: after_sleep.append([time.strftime('%F %T'), what, str(detail)[:400]])
            return
        counts['problems'] += 1
        if len(problems) < 200:
            problems.append([time.strftime('%F %T'), what, str(detail)[:400]])


class Caller:
    """One connection that stays open, as an app has."""
    def __init__(self, project):
        self.project, self.connection = project, None

    def ask(self, method, path, body=None, token=None, expected=(200, 201, 202, 204), headers=None, data=None):
        sent = {'apikey': self.project['key'], 'Content-Type': 'application/json'} | (headers or {})
        if token: sent['Authorization'] = f'Bearer {token}'
        data = json.dumps(body) if body is not None else data
        for attempt in (1, 2):
            is_new = self.connection is None
            if is_new: self.connection = http.client.HTTPSConnection(host, timeout=60, context=context)
            begin = time.time()
            try:
                self.connection.request(method, path, data, sent)
                answer = self.connection.getresponse(); text = answer.read()
                break
            except (http.client.RemoteDisconnected, BrokenPipeError, ConnectionResetError, ssl.SSLEOFError) as error:
                self.connection = None
                # A connection that nobody used for a while may be closed by the other side. Every client tries that once more.
                if is_new or attempt == 2 or time.time() - begin > 1: raise
        took = time.time() - begin
        with lock:
            counts['requests'] += 1
            if took < 20 or not slept_since(begin): times.append(took)
        if answer.status not in expected: raise AssertionError(f'{method} {path.split("?")[0]} answered {answer.status} {text[:300]}')
        return json.loads(text) if text[:1] in (b'{', b'[') else None


class Person:
    def __init__(self, project, number):
        self.project, self.email = project, f'person{number}@example.test'
        self.lock, self.session, self.until = threading.Lock(), None, 0
        self.mine = {}                # confirmed notes: id -> when
        self.gone = set()             # those that were deleted
        self.id = None

    def token(self, caller):
        with self.lock:
            if time.time() > self.until:
                if self.session and random.random() < 0.9:
                    self.session = caller.ask('POST', '/api/v1/auth/refresh', {'refresh_token': self.session['refresh_token']})
                else:
                    self.session = caller.ask('POST', '/api/v1/auth/sign-in', {'email': self.email, 'password': self.project['password']})
                self.until = time.time() + 12 * 60
            return self.session['access_token']


class Device(threading.Thread):
    """Watches a person's notes, as the SDKs do: it connects again whenever the stream ends."""
    def __init__(self, person):
        super().__init__(daemon=True)
        self.person, self.seen, self.since = person, {}, 0

    def run(self):
        caller = Caller(self.person.project)
        while not watched.is_set():
            connection = None
            try:
                token = self.person.token(caller)
                connection = http.client.HTTPSConnection(host, timeout=60, context=context)
                body = json.dumps({'rows': {'mine': 'notes?order=id.desc&limit=200'}})
                connection.request('POST', '/api/v1/live', body, {'apikey': self.person.project['key'], 'Authorization': f'Bearer {token}', 'Content-Type': 'application/json'})
                answer = connection.getresponse()
                if answer.status != 200: raise AssertionError(f'live answered {answer.status} {answer.read(300)}')
                with lock: counts['streams'] += 1
                # Some leave early, as people do.
                leaves = time.time() + random.uniform(60, 900)
                for line in answer:
                    if line.startswith(b'data: '):
                        data = json.loads(line[6:])
                        for row in data.get('rows') or [data.get('row')]:
                            if not row: continue
                            if row['owner'] != self.person.id: problem('SOMEONE ELSE\'S ROW ON A DEVICE', self.person.project['name'])
                            if row['id'] not in self.seen:
                                self.seen[row['id']] = time.time()
                        if data.get('rows') is not None and not self.since: self.since = time.time()
                    if watched.is_set() or time.time() > leaves: break
            except (http.client.HTTPException, OSError): time.sleep(random.uniform(0.2, 1))
            except AssertionError as error: problem('watching', error); time.sleep(5)
            finally:
                if connection: connection.close()


class Visitor(threading.Thread):
    """Uses the app as one of the project's people after the other."""
    def __init__(self, project):
        super().__init__(daemon=True)
        self.project, self.caller, self.files = project, Caller(project), collections.deque()

    def run(self):
        while not over.is_set():
            person = random.choice(self.project['people'])
            what = random.choices(['read', 'write', 'change', 'order', 'file', 'till', 'sleep'], [70, 14, 6, 3, 1.5, 1, 0.2])[0]
            try: getattr(self, what)(person)
            except Exception as error: problem(what, repr(error) if not isinstance(error, AssertionError) else error)
            time.sleep(random.expovariate(1 / setup['pause']))

    def read(self, person):
        rows = self.caller.ask('GET', '/api/v1/data/notes?order=id.desc&limit=20', token=person.token(self.caller))['data']
        if any(row['owner'] != person.id for row in rows): problem('SOMEONE ELSE\'S ROW IN AN ANSWER', self.project['name'])

    def write(self, person):
        answer = self.caller.ask('POST', '/api/v1/data/notes?select=id', {'body': secrets.token_hex(100)}, person.token(self.caller))
        person.mine[answer['data'][0]['id']] = time.time()

    def change(self, person):
        mine = list(person.mine)
        if mine: self.caller.ask('PATCH', f'/api/v1/data/notes?id=eq.{random.choice(mine)}', {'body': secrets.token_hex(100)}, person.token(self.caller))

    def order(self, person):
        self.project['orders'][self.caller.ask('POST', '/api/v1/data/orders?select=id', {'item': 'soup'})['data'][0]['id']] = time.time()

    def till(self, person):
        event = json.dumps({'id': secrets.token_hex(8)})
        signature = hmac.new(self.project['till'].encode(), event.encode(), hashlib.sha256).hexdigest()
        path = urlsplit(self.project['hook']).path
        for _ in range(2): answer = self.caller.ask('POST', path, data=event, headers={'x-signature': signature})
        self.project['jobs'][answer['job']] = time.time()

    def file(self, person):
        content, name, token = os.urandom(50_000), secrets.token_hex(8) + '.bin', person.token(self.caller)
        upload = self.caller.ask('POST', '/api/v1/storage/photos', {'path': name, 'size': len(content), 'type': 'application/octet-stream'}, token)
        self.storage('PUT', upload['url'], content, upload['headers'])
        self.caller.ask('POST', f'/api/v1/uploads/{upload["id"]}', token=token)
        address = self.caller.ask('GET', f'/api/v1/storage/photos/{quote(name)}', token=token)['url']
        if self.storage('GET', address) != content: problem('A FILE HAS ANOTHER CONTENT')
        self.files.append((name, person))
        if len(self.files) > 20:
            name, person = self.files.popleft()
            self.caller.ask('DELETE', f'/api/v1/storage/photos/{quote(name)}', token=person.token(self.caller))
        with lock: counts['files'] += 1

    def storage(self, method, address, content=None, headers={}):
        parts = urlsplit(address)
        connection = http.client.HTTPSConnection(parts.netloc, timeout=30, context=context) if parts.scheme == 'https' else http.client.HTTPConnection(parts.netloc, timeout=30)
        connection.request(method, f'{parts.path}?{parts.query}', content, {name: value for name, value in headers.items() if name.lower() != 'host'})
        answer = connection.getresponse(); text = answer.read(); connection.close()
        if answer.status != 200: raise AssertionError(f'the storage answered {answer.status} {text[:200]}')
        return text

    def sleep(self, person):
        run = self.caller.ask('POST', '/api/v1/agents/sleeper/runs', {'input': random.choice([60, 600, 1800])})
        self.project['runs'][run['id']] = time.time()


def compare(project, caller):
    """Everything older than a minute has to be there once, everywhere. Then it's deleted, so that the project keeps its size."""
    old = time.time() - 60
    sql = lambda text: json.loads(subprocess.run(['runuser', '-u', 'postgres', '--', 'psql', '-X', '-Atq', project['reference'], '-c', f'SELECT coalesce(json_agg(r), \'[]\') FROM ({text}) r'], capture_output=True, text=True, check=True).stdout)
    for person in project['people']:
        rows = {row['id']: row['at'] for row in sql(f"SELECT id, extract(epoch FROM created_at) AS at FROM notes WHERE owner = '{person.id}'")}
        mine = dict(person.mine)
        lost = [id for id, at in mine.items() if at < old and id not in rows]
        extra = [id for id, at in rows.items() if at < old and id not in mine]
        if lost: problem('CONFIRMED ROWS ARE GONE', lost[:10])
        if extra: problem('rows that nobody confirmed', extra[:10])
        for device in person.devices:
            missing = [id for id, at in mine.items() if at < old and at > device.since > 0 and id not in device.seen]
            if missing: problem('a device missed rows', f'{len(missing)} {missing[:5]}')
        done = [id for id, at in mine.items() if at < time.time() - 600]
        for begin in range(0, len(done), 100):
            caller.ask('DELETE', f'/api/v1/data/notes?id=in.({",".join(map(str, done[begin:begin + 100]))})', token=person.token(caller))
        for id in done:
            del person.mine[id]
            for device in person.devices: device.seen.pop(id, None)
        with lock: counts['notes compared'] += len(done)
    orders = {row['id']: row['confirmed'] for row in sql('SELECT id, confirmed FROM orders')}
    for id, at in list(project['orders'].items()):
        if at < old:
            if orders.get(id) != 1: problem('an order was not confirmed exactly once', f'{id}: {orders.get(id)}')
            del project['orders'][id]
            with lock: counts['orders compared'] += 1
    for id, at in list(project['jobs'].items()):
        if at < old:
            job = caller.ask('GET', f'/api/v1/jobs/{id}')
            if job['status'] != 'succeeded': problem('a job of the till', job['status'])
            del project['jobs'][id]
            with lock: counts['webhooks compared'] += 1
    for id, at in list(project['runs'].items()):
        if at < time.time() - 1900:
            run = caller.ask('GET', f'/api/v1/runs/{id}')
            if run['status'] != 'completed': problem('a run that slept', run['status'])
            del project['runs'][id]
            with lock: counts['sleeping runs compared'] += 1
    # Every minute once. The very newest may still be on its way.
    ticks = sql("SELECT extract(epoch FROM minute)::bigint AS at, times FROM ticks WHERE minute < now() - interval '90 seconds' ORDER BY minute")
    twice = [tick for tick in ticks if tick['times'] != 1]
    gaps = [after['at'] for before, after in zip(ticks, ticks[1:]) if after['at'] - before['at'] != 60
        and not any(asleep < after['at'] and until > before['at'] for asleep, until in sleeps)]
    if twice: problem('a time of the schedule came twice', twice[:5])
    if gaps: problem('times of the schedule are missing before', [time.strftime('%F %T', time.gmtime(at)) for at in gaps[:5]])
    if len(ticks) > 1:
        caller.ask('DELETE', f'/api/v1/data/ticks?minute=lt.{quote(time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(ticks[-1]["at"])))}')
        with lock: counts['minutes compared'] += len(ticks) - 1
    caller.ask('DELETE', '/api/v1/data/orders?confirmed=eq.1&created_at=lt.' + quote(time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(time.time() - 600))))


def measure():
    global times
    def pss(pid):
        try: return next(int(line.split()[1]) for line in open(f'/proc/{pid}/smaps_rollup') if line.startswith('Pss:')) / 1024
        except (OSError, StopIteration): return 0
    def pids(unit): return [int(pid) for path in glob.glob(f'/sys/fs/cgroup/system.slice/**/{unit}/cgroup.procs', recursive=True) for pid in open(path).read().split()]
    memory = {name: round(sum(pss(pid) for pid in pids(unit)), 1) for name, unit in
        {'web': 'stacship-web@*.service', 'jobs': 'stacship-jobs.service', 'agents': 'stacship-agents.service', 'scheduler': 'stacship-scheduler.service', 'caddy': 'caddy.service', 'postgres': 'postgresql@18-main.service'}.items()}
    sql = lambda text: subprocess.run(['runuser', '-u', 'postgres', '--', 'psql', '-X', '-Atq', 'stacship', '-c', text], capture_output=True, text=True).stdout.strip()
    sizes = sql("SELECT pg_database_size('stacship') / 1000000, (SELECT sum(pg_database_size(oid)) / 1000000 FROM pg_database WHERE datname LIKE 'p\\_%')::int, (SELECT count(*) FROM pg_stat_activity), (SELECT sum(size) / 1000000 FROM pg_ls_waldir())::int").split('|')
    disk = os.statvfs('/')
    with lock:
        taken, times = sorted(times), []
        numbers = dict(counts)
    available = next(int(line.split()[1]) for line in open('/proc/meminfo') if line.startswith('MemAvailable')) / 1024
    samples.append({'at': round(time.time()), 'memory': memory, 'free': round(available), 'load': os.getloadavg()[1],
        'control': int(sizes[0]), 'projects': int(sizes[1]), 'connections': int(sizes[2]), 'wal': int(sizes[3]), 'disk': round((disk.f_blocks - disk.f_bfree) * disk.f_frsize / 1e6),
        'requests': len(taken), 'half': round(taken[len(taken) // 2] * 1000, 1) if taken else 0, 'most99': round(taken[int(len(taken) * 0.99)] * 1000, 1) if taken else 0,
        'slowest': round(taken[-1] * 1000) if taken else 0, 'counts': numbers})


def save(name):
    with open(f'{folder}/{name}.new', 'w') as file: json.dump({'began': began, 'end': end, 'counts': counts, 'problems': problems, 'after_sleep': after_sleep, 'sleeps': sleeps, 'restarts': restarts, 'samples': samples}, file)
    os.rename(f'{folder}/{name}.new', f'{folder}/{name}')


def update():
    """What a new version or a change of the settings does. Nobody may notice."""
    done = subprocess.run(['stacship-server', 'restart'], capture_output=True, text=True)
    if done.returncode: problem('an update', done.stdout[-200:] + done.stderr[-200:])
    with lock: counts['updates'] += 1


def prepare():
    threads = []
    for project in setup['projects']:
        project |= {'people': [Person(project, number) for number in range(5)], 'orders': {}, 'jobs': {}, 'runs': {}}
        caller = Caller(project)
        for person in project['people']:
            person.token(caller)
            person.id = person.session['user']['id']
            # What an earlier try left.
            caller.ask('DELETE', '/api/v1/data/notes?id=gt.0', token=person.session['access_token'])
            person.devices = [Device(person) for _ in range(2)]
            threads += person.devices
        caller.ask('DELETE', '/api/v1/data/orders?id=gt.0')
        caller.ask('DELETE', '/api/v1/data/ticks?minute=gt.2000-01-01')
        threads += [Visitor(project) for _ in range(setup['visitors'])]
    return threads


def main():
    started = time.time()
    while True:
        try: threads = prepare(); break
        # Everything else restarts at the same moment, too.
        except Exception:
            if not is_again or time.time() - started > 600: raise
            time.sleep(1)
    if is_again: restarts.append([started, round(time.time() - started)])
    for thread in threads: thread.start(); time.sleep(0.02)
    threading.Thread(target=pulse, daemon=True).start()
    next_compare, next_sample, next_update, known = time.time() + setup['compare'], time.time() + 60, time.time() + setup['update'], len(sleeps)
    while time.time() < end and not os.path.exists(f'{folder}/stop'):
        time.sleep(1)
        now = time.time()
        for asleep, until in sleeps[known:]:
            known += 1
            next_sample, next_update = next_sample + until - asleep, next_update + until - asleep
            next_compare = max(next_compare, until + 180)
        if now >= next_sample:
            next_sample += 60
            try: measure()
            except Exception: problem('measuring', traceback.format_exc()[-300:])
            save('state.json')
        if now >= next_update:
            next_update += setup['update']
            threading.Thread(target=update, daemon=True).start()
        if now >= next_compare:
            next_compare += setup['compare']
            for project in setup['projects']:
                try: compare(project, Caller(project))
                except Exception as error: problem('comparing', repr(error))
    over.set()
    for thread in threads:
        if isinstance(thread, Visitor): thread.join(30)
    # What the computer slept through needs a moment to be made up for.
    time.sleep(65)
    while slept_since(time.time() - 180): time.sleep(5)
    for project in setup['projects']:
        try: compare(project, Caller(project))
        except Exception as error: problem('comparing', repr(error))
    watched.set()
    measure()
    save('end.json')


def crowd():
    """1,000 devices, each with a connection of its own, while eight new rows a second arrive for all of a project."""
    def show(what):
        time.sleep(5); measure(); sample = samples[-1]
        print(f"{what}: {sample['memory']}, {sample['connections']} connections to Postgres, load {sample['load']}", flush=True)
    delays, open_ones, failed, stop = [], [], [], threading.Event()
    people = []
    for project in setup['projects']:
        caller, person = Caller(project), Person(project, 0)
        people.append((project, person, caller, person.token(caller)))

    def watch(project, token):
        try:
            connection = http.client.HTTPSConnection(host, timeout=120, context=context)
            connection.request('POST', '/api/v1/live', json.dumps({'rows': {'mine': 'notes?order=id.desc&limit=5'}}), {'apikey': project['key'], 'Authorization': f'Bearer {token}', 'Content-Type': 'application/json'})
            answer = connection.getresponse()
            if answer.status != 200: return failed.append((answer.status, answer.read(200)))
            with lock: open_ones.append(connection)
            for line in answer:
                if stop.is_set(): return
                if line.startswith(b'data: ') and b'"row":' in line:
                    sent = json.loads(line[6:])['row']['body'].split(' ')
                    if sent[0] == 'crowd':
                        with lock: delays.append(time.time() - float(sent[1]))
        except Exception as error:
            if not stop.is_set(): failed.append(repr(error))

    show('before')
    begin = time.time()
    for n in range(1000):
        project, _, _, token = people[n % len(people)]
        threading.Thread(target=watch, args=(project, token), daemon=True).start()
    while len(open_ones) + len(failed) < 1000 and time.time() - begin < 60: time.sleep(0.05)
    print(f'{len(open_ones)} watch after {time.time() - begin:.1f} s, {len(failed)} failed {failed[:3]}', flush=True)
    show('1,000 watch and nothing changes')
    begin = time.time()
    while time.time() - begin < 25:
        for project, _, caller, token in people:
            caller.ask('POST', '/api/v1/data/notes', {'body': f'crowd {time.time()}'}, token)
        time.sleep(max(0, 1 - (time.time() - begin) % 1))
    show('after 25 s with 8 new rows a second')
    delays.sort()
    print(f'{len(delays)} rows arrived, half within {delays[len(delays) // 2]:.2f} s, 95% within {delays[int(len(delays) * 0.95)]:.2f} s, all within {delays[-1]:.2f} s, {len(failed)} failed', flush=True)
    stop.set()
    for _, _, caller, token in people: caller.ask('DELETE', '/api/v1/data/notes?body=like.crowd*', token=token)
    for connection in open_ones:
        try: connection.sock.shutdown(2)
        except (OSError, AttributeError): pass
    time.sleep(20)
    show('everyone is gone')


crowd() if sys.argv[2] == 'crowd' else main()
