// Every name in `server` of `cases.json`, on the server of `scripts/sdk-server-test.sh`.
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import 'package:http/http.dart' as http;
import 'package:stacship_sdk/stacship.dart';
import 'package:test/test.dart';

import 'support.dart';

/// As `stacship sdk dart` writes it, for the columns that matter here.
abstract final class NotesTable {
  static const rows = DbTable<NotesRow>('notes', NotesRow.fromJson, key: ['id']);
  static const id = DbColumn<NotesRow, int>('id');
  static const body = DbColumn<NotesRow, String>('body');
  static const stars = DbColumn<NotesRow, int?>('stars');
  static const mood = DbColumn<NotesRow, String>('mood');
  static const order = DbColumn<NotesRow, String?>('order');
  static const hard = DbColumn<NotesRow, String?>('it\'s, "hard"');
  static NewRow<NotesRow> row({required String body, int? stars, String? order, String? hard}) => NewRow({
        'body': body,
        if (stars != null) 'stars': stars,
        if (order != null) 'order': order,
        if (hard != null) 'it\'s, "hard"': hard,
      });
}

final class NotesRow {
  const NotesRow({required this.id, required this.owner, required this.body, required this.stars, required this.mood});
  factory NotesRow.fromJson(Map<String, dynamic> json) => NotesRow(
        id: json['id'] as int,
        owner: json['owner'] as String,
        body: json['body'] as String,
        stars: json['stars'] as int?,
        mood: json['mood'] as String,
      );
  final int id;
  final String owner;
  final String body;
  final int? stars;
  final String mood;
}

final pairs = DbTable.named('pairs');
final shopOf = pairs.column<String>('shop');
NewRow<AnyRow> pair(String shop, int id) => NewRow({'shop': shop, 'id': id});

final env = jsonDecode(File(Platform.environment['SDK_TEST']!).readAsStringSync()) as AnyRow;
final url = env['url'] as String;
final public = env['public'] as String;
final secret = env['secret'] as String;
final password = randomText();
final server = StacShip(url: url, key: secret);
final clients = <StacShip>[server];
final errors = <StacShipError>[];

String randomText() => List.generate(16, (_) => Random.secure().nextInt(36).toRadixString(36)).join();
String addressOf(String name) => '$name.${randomText().substring(0, 8)}@example.test';

/// Sends everything on, unless [handler] does something else with it.
final class Through extends http.BaseClient {
  Through(this.handler);
  final Future<http.StreamedResponse> Function(http.BaseRequest request, http.Client inner) handler;
  final inner = http.Client();
  @override
  Future<http.StreamedResponse> send(http.BaseRequest request) => handler(request, inner);
  @override
  void close() => inner.close();
}

StacShip client({SessionStore? store, http.Client? through, String? at, String? key, String? token}) {
  final app = StacShip(url: at ?? url, key: key ?? public, store: store, client: through, token: token);
  clients.add(app);
  return app;
}

/// Someone new, who is signed in.
Future<StacShip> person(String name, {SessionStore? store, http.Client? through, String? at}) async {
  final email = addressOf(name);
  await server.users.create(email: email, password: password);
  final app = client(store: store, through: through, at: at);
  await app.auth.signIn(email: email, password: password);
  return app;
}

Future<String> wrong(Future<Object?> work) async {
  final error = await failure(work);
  errors.add(error);
  return error.code.value;
}

/// The emails are in the worker's log, one after the other.
Future<String> code(String what) => until(() async {
      final mail = await File(env['mail'] as String).readAsString();
      final parts = mail.split(RegExp('(?=Subject:)|(?=To:)')).where((part) => part.contains(what));
      return parts.isEmpty ? null : RegExp('$what[^0-9]*(\\d{6})').firstMatch(parts.last)?[1];
    }, 'a code to $what');

/// Passes everything on to the server, until it's told to break.
final class Proxy {
  final _open = <Socket>{};
  late ServerSocket _listener;
  late final int port = _listener.port;

  Future<void> start([int? at]) async {
    _listener = await ServerSocket.bind('localhost', at ?? 0);
    _listener.listen((from) async {
      final to = await Socket.connect('localhost', Uri.parse(url).port);
      for (final (one, other) in [(from, to), (to, from)]) {
        _open.add(one);
        one.done.ignore();
        one.listen(other.add, onError: (_) => other.destroy(), onDone: other.destroy);
      }
    });
  }

  // The server only answers to the name it knows...
  String get address => 'http://localhost:$port';

  Future<void> stop() async {
    await _listener.close();
    for (final socket in _open) {
      socket.destroy();
    }
    _open.clear();
  }
}

/// What the server calls for `[jobs.push]`.
final pushed = <Object?>[];
Future<void> receive(HttpRequest request) async {
  final headers = <String, String>{};
  request.headers.forEach((name, values) => headers[name] = values.join(','));
  final body = await utf8.decodeStream(request);
  try {
    readJob(headers: headers, body: body, secret: 'whsec_c29tZXRoaW5nIGVsc2U=');
    pushed.add('accepted with a wrong secret');
  } on StacShipError catch (error) {
    pushed.add(error.code);
  }
  final job = readJob(headers: headers, body: body, secret: env['jobSecret'] as String);
  pushed.add(job.input);
  request.response
    ..headers.contentType = ContentType.json
    ..write(jsonEncode({'got': job.name}));
  await request.response.close();
}

/// What Google does, for its two ways to sign in.
final class Google {
  final _folder = Directory.systemTemp.createTempSync('stacship-google');
  Map<String, String> _asked = {};
  late final String _modulus;
  late final HttpServer _server;

  static String _text(List<int> bytes) => base64Url.encode(bytes).replaceAll('=', '');

  Future<List<int>> _openssl(List<String> arguments, [List<int>? input]) async {
    final process = await Process.start('openssl', arguments);
    if (input != null) process.stdin.add(input);
    await process.stdin.close();
    unawaited(process.stderr.drain<void>());
    return process.stdout.expand((bytes) => bytes).toList();
  }

  String get _key => '${_folder.path}/key.pem';

  Future<void> start() async {
    await _openssl(['genrsa', '-out', _key, '2048']);
    final line = utf8.decode(await _openssl(['rsa', '-in', _key, '-noout', '-modulus'])).trim().split('=').last;
    _modulus = _text([for (var i = 0; i < line.length; i += 2) int.parse(line.substring(i, i + 2), radix: 16)]);
    _server = await HttpServer.bind('127.0.0.1', env['googlePort'] as int);
    _server.listen((request) async {
      void answer(Object value) => request.response.write(jsonEncode(value));
      switch (request.uri.path) {
        case '/google/keys':
          answer({
            'keys': [
              {'kty': 'RSA', 'alg': 'RS256', 'use': 'sig', 'kid': 'stand-in', 'e': 'AQAB', 'n': _modulus},
            ],
          });
        case '/google/token':
          answer({'id_token': await idToken('1', 'dee@gmail.com', nonce: _asked['nonce'])});
        default:
          _asked = request.uri.queryParameters;
          final back = Uri.parse(_asked['redirect_uri']!);
          await request.response.redirect(
            back.replace(queryParameters: {'state': _asked['state'], 'code': 'from-google'}),
          );
          return;
      }
      await request.response.close();
    });
  }

  Future<String> idToken(String subject, String email, {String? nonce}) async {
    final now = DateTime.now().millisecondsSinceEpoch ~/ 1000;
    final claims = {
      'iss': 'https://accounts.google.com',
      'aud': '1234.apps.googleusercontent.com',
      'sub': subject,
      'email': email,
      'email_verified': true,
      if (nonce != null) 'nonce': nonce,
      'iat': now,
      'exp': now + 3600,
    };
    final content = [
      for (final part in [
        {'alg': 'RS256', 'kid': 'stand-in'},
        claims,
      ])
        _text(utf8.encode(jsonEncode(part))),
    ].join('.');
    return '$content.${_text(await _openssl(['dgst', '-sha256', '-sign', _key], utf8.encode(content)))}';
  }

  Future<void> stop() async {
    await _server.close(force: true);
    _folder.deleteSync(recursive: true);
  }
}

late StacShip ann, ben;
late HttpServer receiver;
final google = Google();

final running = <String, Future<void>>{};
final together = <String, Future<void> Function()>{};

/// These don't share anything, so all of them start at once.
void withOthers(String name, Future<void> Function() work) {
  together[name] = work;
  test(name, () => running[name], timeout: const Timeout(Duration(seconds: 45)));
}

/// For those that share something with others, such as a worker.
void alone(String name, Future<void> Function() work) =>
    test(name, work, timeout: const Timeout(Duration(seconds: 45)));

void main() {
  setUpAll(() async {
    receiver = await HttpServer.bind('127.0.0.1', env['jobPort'] as int)
      ..listen(receive);
    await google.start();
    final both = await Future.wait([person('ann'), person('ben')]);
    ann = both.first;
    ben = both.last;
    for (final MapEntry(key: name, value: work) in together.entries) {
      running[name] = work()..ignore();
    }
  });
  tearDownAll(() async {
    await receiver.close(force: true);
    await google.stop();
    for (final app in clients) {
      app.close();
    }
  });

  withOthers('names that are hard for an address', () async {
    final app = await person('una');
    final notes = app.from(NotesTable.rows);
    const text = 'a,b (c) "d" \\ + & Größe 日本';
    await notes.insert(NotesTable.row(body: text, order: text, hard: text));
    final found = await notes
        .select([NotesTable.order, NotesTable.hard])
        .where(NotesTable.body.isIn([text, 'x']))
        .where(NotesTable.order.eq(text))
        .where(NotesTable.hard.eq(text))
        .order(NotesTable.hard)
        .get();
    expect(found.rows, [
      {'order': text, 'it\'s, "hard"': text},
    ]);
  });

  withOthers('signing up with the code from the email', () async {
    final app = client();
    final email = addressOf('new');
    final heard = <String?>[];
    app.auth.changes.listen((user) => heard.add(user?.email));
    await app.auth.signUp(email: email);
    expect(await wrong(app.auth.verify(email: email, code: '000000', password: password)), 'code_invalid');
    final user = await app.auth.verify(email: email, code: await code('finish signing up:'), password: password);
    expect(app.auth.user!.id, user.id);
    await app.auth.signOut();
    expect(app.auth.user, isNull);
    await pause(20);
    expect(heard, [null, email, null]);
    expect(await wrong(app.auth.signIn(email: email, password: 'something else')), 'sign_in_failed');

    // Each address gets one email a minute...
    final other = (await person('new')).auth.user!.email;
    await app.auth.forgotPassword(email: other);
    await app.auth.resetPassword(email: other, code: await code('password:'), password: randomText());
    expect(app.auth.user!.email, other);
  });

  withOthers('signing in with Google, in the browser and with its token', () async {
    final app = client();
    await app.auth.signInWithToken(SignInProvider.google, idToken: await google.idToken('2', 'gus@gmail.com'));
    expect(app.auth.user!.email, 'gus@gmail.com');

    final other = client();
    const welcome = 'http://localhost:3000/welcome';
    var next = await other.auth.signInWith(SignInProvider.google, redirectUrl: welcome);
    // Google, StacShip, and the website again...
    final browser = http.Client();
    for (var turn = 0; turn < 2; turn++) {
      final answer = await browser.send(http.Request('GET', next)..followRedirects = false);
      next = next.resolve(answer.headers['location']!);
    }
    browser.close();
    expect('$next', startsWith('$welcome?code='));
    expect((await other.auth.finishSignIn(next))!.email, 'dee@gmail.com');
    expect((await other.auth.load()).providers, [SignInProvider.google]);
  });

  withOthers('a changed password and address, and a deleted account', () async {
    final (app, other) = (await person('dee'), client());
    await other.auth.signIn(email: app.auth.user!.email, password: password);
    final second = randomText();
    final ended = await app.auth.changePassword(currentPassword: password, password: second);
    expect(ended.sessionsEnded, 1);
    expect(await wrong(other.auth.load()), 'token_invalid');
    expect(other.auth.user, isNull);

    final email = addressOf('dee');
    await app.auth.changeEmail(email: email, password: second);
    await app.auth.confirmEmail(code: await code('from now on:'));
    expect(app.auth.user!.email, email);
    await server.users.update(app.auth.user!.id, role: 'editor');
    expect((await app.auth.load()).role, 'editor');
    expect(app.auth.user!.role, 'editor');

    await app.auth.deleteAccount(password: second);
    expect(app.auth.user, isNull);
    expect((await server.users.list(email: email)).total, 0);
  });

  withOthers('ten requests at once renew an ended session once', () async {
    final kept = Kept();
    var renewals = 0;
    http.Client counting() => Through((request, inner) {
          if (request.url.path.endsWith('/auth/refresh')) renewals++;
          return inner.send(request);
        });
    var app = await person('eve', store: kept);
    for (final change in [
      {'ends': 1},
      {'access_token': 'broken'},
    ]) {
      final before = kept.session['refresh_token'];
      kept.change(change);
      app = client(store: kept, through: counting());
      await Future.wait([for (var i = 0; i < 10; i++) app.from(NotesTable.rows).limit(1).get()]);
      expect(kept.session['refresh_token'], isNot(before));
    }
    expect(renewals, 2);
    // Something that changes rows isn't sent twice, because the first one was refused...
    kept.change({'access_token': 'broken'});
    app = client(store: kept);
    await app.from(NotesTable.rows).insert(NotesTable.row(body: 'once'));
    expect((await app.from(NotesTable.rows).get()).rows, hasLength(1));
    expect(await app.auth.token(), kept.session['access_token']);
  });

  withOthers('a renewal without an answer keeps the person signed in', () async {
    final kept = Kept();
    await person('fay', store: kept);
    kept.change({'ends': 1});
    var lost = 0;
    final app = client(
      store: kept,
      through: Through((request, inner) async {
        final answer = await inner.send(request);
        // The server did it, and nobody heard...
        if (request.url.path.endsWith('/auth/refresh') && lost++ < 2) throw http.ClientException('lost');
        return answer;
      }),
    );
    await app.from(NotesTable.rows).insert(NotesTable.row(body: 'still here'));
    expect(lost, 3);
    expect(app.auth.user, isNotNull);
    // The app starts again...
    final again = client(store: kept);
    await again.ready;
    expect(again.auth.user!.id, app.auth.user!.id);
    expect((await again.from(NotesTable.rows).first())!.body, 'still here');
  });

  withOthers('a session that is over signs the person out and does nothing in their name', () async {
    final app = await person('gil');
    final id = app.auth.user!.id;
    final other = client();
    await other.auth.signIn(email: app.auth.user!.email, password: password);
    await other.auth.signOut(everywhere: true);
    // `pairs` takes rows from anyone, so a guest's request would work...
    expect(await wrong(app.from(pairs).insert(pair(id, 1))), 'token_invalid');
    expect(app.auth.user, isNull);
    expect((await server.from(pairs).where(shopOf.eq(id)).get()).rows, isEmpty);
  });

  withOthers('a request of one person is never sent as another one', () async {
    final kept = Kept();
    await person('hal', store: kept);
    kept.change({'ends': 1});
    final app = client(
      store: kept,
      through: Through((request, inner) async {
        if (request.url.path.endsWith('/auth/refresh')) await pause(500);
        return inner.send(request);
      }),
    );
    await app.ready;
    final (first, email) = (app.auth.user!.id, ben.auth.user!.email);
    final late = wrong(app.from(pairs).insert(pair(first, 1)));
    await app.auth.signIn(email: email, password: password);
    expect(await late, 'signed_out');
    expect(app.auth.user!.email, email);
    expect((await server.from(pairs).where(shopOf.eq(first)).get()).rows, isEmpty);
  });

  withOthers('a blocked person is signed out', () async {
    final app = await person('ida');
    await server.users.update(app.auth.user!.id, blocked: true);
    expect(await wrong(app.from(NotesTable.rows).limit(1).get()), anyOf('token_invalid', 'permission_denied'));
    expect(app.auth.user, isNull);
  });

  withOthers('a server acts for the person who sent it a token', () async {
    final app = await person('sue');
    await app.from(NotesTable.rows).insert(NotesTable.row(body: 'for the server'));
    await ben.from(NotesTable.rows).insert(NotesTable.row(body: 'of someone else'));
    final asSue = client(key: secret, token: await app.auth.token());
    final rows = (await asSue.from(NotesTable.rows).get()).rows;
    expect(rows.single.owner, app.auth.user!.id);
    expect((await server.from(NotesTable.rows).get()).rows.length, greaterThan(1));
    expect(await wrong(client(key: secret, token: 'wrong').from(NotesTable.rows).get()), 'token_invalid');
    expect(await wrong(asSue.users.list()), 'permission_denied');
  });

  withOthers('files are uploaded, listed, read, replaced and deleted', () async {
    final photos = ann.files('photos');
    final path = 'trips/été & co/50%/${randomText()}.txt';
    final shares = <double>[];
    final file = await photos.upload(path, utf8.encode('hello'), type: 'text/plain', onProgress: shares.add);
    expect([file.path, file.size, file.type, file.owner], [path, 5, 'text/plain', ann.auth.user!.id]);
    expect(shares, [0, 0.99, 1]);
    final address = await photos.url(path);
    expect(await photos.url(path), address);
    expect(utf8.decode(await photos.download(path)), 'hello');

    expect(await wrong(photos.upload(path, [1])), 'already_exists');
    expect((await photos.upload(path, [104, 105], replace: true)).id, file.id);
    expect(utf8.decode(await photos.download(path)), 'hi');
    expect((await photos.list(prefix: 'trips/', limit: 1)).files.single.path, path);
    expect(await wrong(ben.files('photos').url(path)), 'not_found');
    expect((await photos.delete(path)).deleted, file.id);
    expect(await wrong(photos.get(path)), 'not_found');
  });

  withOthers('a large file, one that is cancelled, and one that breaks off', () async {
    var (breaks, refuses, tries) = (false, false, 0);
    final app = await person(
      'pam',
      through: Through((request, inner) async {
        final isUpload = request.method == 'PUT';
        if (isUpload && refuses) return http.StreamedResponse(const Stream.empty(), 403);
        if (isUpload && breaks && tries++ == 0) await halfOf(request);
        return inner.send(request);
      }),
    );
    final photos = app.files('photos');
    final large = Uint8List(50000000);
    expect((await photos.upload('large.bin', large)).size, 50000000);
    await photos.delete('large.bin');

    final stop = Completer<void>();
    final cancelled = photos.upload(
      'cancelled.bin',
      large,
      cancel: stop.future,
      onProgress: (share) => share > 0.1 && !stop.isCompleted ? stop.complete() : null,
    );
    expect(await wrong(cancelled), 'cancelled');
    expect(await wrong(photos.get('cancelled.bin')), 'not_found');

    breaks = true;
    expect((await photos.upload('broken.bin', utf8.encode('whole'))).size, 5);
    expect(tries, 2);
    refuses = true;
    expect(await wrong(photos.upload('refused.bin', [1])), 'upload_incomplete');
    refuses = false;
    // Read piece by piece, as from a file...
    Stream<List<int>> pieces() => Stream.fromIterable([
          [1, 2],
          [3],
        ]);
    expect((await photos.uploadFrom('pieces.bin', pieces, size: 3)).size, 3);
    expect(await photos.download('pieces.bin'), [1, 2, 3]);
    // What doesn't have the size that it said is refused, and nothing is left...
    expect(await wrong(photos.uploadFrom('short.bin', pieces, size: 9)), 'no_connection');
    expect(await wrong(photos.get('short.bin')), 'not_found');
  });

  withOthers('agents run as the person who starts them, and once for each key', () async {
    final app = await person('jo');
    await app.from(NotesTable.rows).insertAll([NotesTable.row(body: 'a'), NotesTable.row(body: 'b')]);
    final run = await app.agents.start('helper', idempotencyKey: 'one');
    expect((await app.agents.start('helper', idempotencyKey: 'one')).id, run.id);
    final ended = await app.agents.wait(run.id);
    expect([
      ended.status,
      ended.output
    ], [
      RunStatus.completed,
      {'notes': 2},
    ]);
    expect((await app.agents.list(agent: 'helper')).runs.map((run) => run.id), [run.id]);
    expect(await wrong(ben.agents.wait(run.id)), 'not_found');
    expect(await wrong(client().agents.start('helper')), 'permission_denied');
  });

  withOthers('a wrong live query fails alone', () async {
    final app = await person('lea');
    final codes = <String>[];
    List<NotesRow>? shown;
    void failed(Object error) => codes.add((error as StacShipError).code);
    final all = [
      app.from(NotesTable.rows).live().listen((rows) => shown = rows),
      app.from(DbTable.named('unwatched')).live().listen(null, onError: failed),
      app.from(NotesTable.rows).where(const DbColumn<NotesRow, int>('nope').eq(1)).live().listen(null, onError: failed),
      app.agents.live('00000000-0000-4000-8000-000000000000').listen(null, onError: failed),
    ];
    await until(() => shown != null && codes.length == 3, 'three errors, not $codes');
    expect(codes..sort(), ['column_not_found', 'invalid_query', 'not_found']);
    await app.from(NotesTable.rows).insert(NotesTable.row(body: 'works'));
    await until(() => shown!.length == 1);
    await Future.wait([for (final one in all) one.cancel()]);
  });

  withOthers('signing out empties a live list, and signing in fills it', () async {
    final app = await person('mia');
    await app.from(NotesTable.rows).insert(NotesTable.row(body: 'mine'));
    final email = app.auth.user!.email;
    var shown = <NotesRow>[];
    final listening = app.from(NotesTable.rows).live().listen((rows) => shown = rows);
    await until(() => shown.length == 1);
    final leaving = app.auth.signOut();
    await pause(0);
    expect(shown, isEmpty);
    await leaving;
    await pause(300);
    expect(shown, isEmpty);
    await app.auth.signIn(email: email, password: password);
    await until(() => shown.length == 1);
    await listening.cancel();
  });

  withOthers('a live list goes on after the server was away, without a row missing', () async {
    final between = Proxy();
    await between.start();
    final app = await person('noa', at: between.address);
    final direct = client();
    await direct.auth.signIn(email: app.auth.user!.email, password: password);
    final (mine, theirs) = (app.from(NotesTable.rows), direct.from(NotesTable.rows));
    var shown = '';
    final list = mine.order(NotesTable.id);
    final listening = list.live().listen((rows) => shown = rows.map((row) => row.body).join(','));
    await mine.insert(NotesTable.row(body: 'before'));
    await until(() => shown == 'before');
    await between.stop();
    expect(await wrong(mine.insert(NotesTable.row(body: 'lost'))), 'no_connection');
    await theirs.insert(NotesTable.row(body: 'during'));
    // Reading waits for the server to be back...
    final reading = list.get();
    await pause(400);
    await between.start(between.port);
    expect((await reading).rows, hasLength(2));
    await until(() => shown == 'before,during', 'the row from the time without a server', 20);
    await theirs.insert(NotesTable.row(body: 'after'));
    await until(() => shown == 'before,during,after');
    await listening.cancel();
    await between.stop();
  });

  withOthers('more than ten live lists', () async {
    final app = await person('oda');
    final shown = List.filled(23, -1);
    final all = [
      for (var i = 0; i < shown.length; i++)
        app.from(NotesTable.rows).where(NotesTable.stars.gte(i)).live().listen((rows) => shown[i] = rows.length),
    ];
    await until(() => shown.every((count) => count == 0));
    await app.from(NotesTable.rows).insert(NotesTable.row(body: 'x', stars: 11));
    final wanted = [for (var i = 0; i < shown.length; i++) i <= 11 ? 1 : 0];
    await until(() => '$shown' == '$wanted', '$wanted');
    await Future.wait([for (final one in all) one.cancel()]);
  });

  alone('rows can be added, read, changed and deleted', () async {
    final notes = (await person('ray')).from(NotesTable.rows);
    expect(await notes.insert(NotesTable.row(body: 'one', stars: 1)), 1);
    final two = await notes.select([NotesTable.id, NotesTable.stars]).returning().insert(NotesTable.row(body: 'two'));
    expect(two, {'id': two['id'], 'stars': null});
    final [three] = await notes.returning().insertAll([NotesTable.row(body: 'three', stars: 3)]);
    expect([three.body, three.stars, three.mood], ['three', 3, 'new']);

    final page = await notes
        .select([NotesTable.body])
        .order(NotesTable.stars, desc: true, nullsFirst: false)
        .limit(2)
        .count()
        .get();
    expect(page.rows, [
      {'body': 'three'},
      {'body': 'one'},
    ]);
    expect([page.hasMore, page.total], [true, 3]);
    expect((await notes.where(NotesTable.stars.eq(null)).first())!.body, 'two');
    expect((await notes.where(NotesTable.stars.neq(null)).where(NotesTable.stars.gt(1)).get()).rows, hasLength(1));
    expect((await notes.where(NotesTable.body.ilike('T*')).get()).rows, hasLength(2));
    expect(await notes.where(NotesTable.id.eq(-1)).first(), isNull);

    final changed = await notes
        .where(NotesTable.id.eq(two['id'] as int))
        .select([NotesTable.stars])
        .returning()
        .update([NotesTable.stars.to(5)]);
    expect(changed, [
      {'stars': 5},
    ]);
    final both = notes.where(NotesTable.body.isIn(['one', 'two']));
    expect(await both.update([NotesTable.mood.to('great'), NotesTable.stars.to(null)]), 2);
    expect(await wrong(notes.delete()), 'filter_required');
    expect(await notes.where(NotesTable.body.notIn(['one'])).returning().delete(), hasLength(2));
    expect(await notes.where(NotesTable.id.neq(0)).delete(), 1);
  });

  alone('each person only sees their own rows, also live', () async {
    final (seenByAnn, seenByBen) = (<List<NotesRow>>[], <List<NotesRow>>[]);
    final all = [
      ann.from(NotesTable.rows).live().listen(seenByAnn.add),
      ben.from(NotesTable.rows).live().listen(seenByBen.add),
    ];
    await until(() => seenByAnn.isNotEmpty && seenByBen.isNotEmpty);
    final before = seenByBen.last.length;
    final note = await ann.from(NotesTable.rows).returning().insert(NotesTable.row(body: 'only for Ann'));
    await until(() => seenByAnn.last.any((row) => row.id == note.id));
    await ben.from(NotesTable.rows).insert(NotesTable.row(body: 'only for Ben'));
    await until(() => seenByBen.last.length == before + 1);
    expect(seenByBen.expand((rows) => rows).every((row) => row.owner == ben.auth.user!.id), isTrue);
    final mine = ben.from(NotesTable.rows).where(NotesTable.id.eq(note.id));
    expect(await mine.first(), isNull);
    expect(await mine.delete(), 0);
    expect((await client().from(NotesTable.rows).get()).rows, isEmpty);
    await Future.wait([for (final one in all) one.cancel()]);
  });

  alone('a run can be waited for, cancelled and tried again', () async {
    final slow = await server.agents.start('helper', input: {'seconds': 60});
    expect(await wrong(server.agents.wait(slow.id, cancel: pause(300))), 'cancelled');
    final waiting = server.agents.wait(slow.id);
    await server.agents.cancel(slow.id);
    expect((await waiting).status, RunStatus.cancelled);
    // The table doesn't exist, which is the agent's mistake...
    final run = await server.agents.start('helper', input: {'fails': true});
    final failed = await server.agents.wait(run.id);
    expect([failed.status, failed.error], [RunStatus.failed, contains('nothing')]);
    await server.agents.retry(run.id);
    expect((await server.agents.wait(run.id)).status, RunStatus.failed);
    expect((await server.agents.events(run.id)).events.map((event) => event.kind), contains('step_failed'));
  });

  alone('jobs are done by a worker, and waited for', () async {
    final stop = Completer<void>();
    final seen = <Object?>[];
    final jobs = await Future.wait([
      for (final film in [1, 2, 3]) server.jobs.add('render', input: {'film': film}, priority: film),
    ]);
    final working = server.jobs.work({
      'render': (job, _) async {
        seen.add([job.input, job.attempt]);
        await pause(50);
        return {'film': (job.input as AnyRow)['film'], 'ready': true};
      },
    }, atOnce: 2, cancel: stop.future);
    final results = await Future.wait([for (final job in jobs) server.jobs.wait(job.id)]);
    expect(results.map((job) => job.result), [
      for (final film in [1, 2, 3]) {'film': film, 'ready': true},
    ]);
    expect(seen.first, [
      {'film': 3},
      1,
    ]);
    stop.complete();
    await working;
    final later = await server.jobs.add('render', runAt: DateTime.now().add(const Duration(hours: 1)));
    expect((await server.jobs.cancel(later.id)).status, JobStatus.cancelled);
    expect(await wrong(ann.jobs.add('render')), anyOf('scope_missing', 'permission_denied'));
  });

  alone('a job that fails says why and is tried again', () async {
    final stop = Completer<void>();
    final added = await server.jobs.add('render', input: {'fails': true});
    final working = server.jobs.work({'render': (_, __) => throw 'no film'}, cancel: stop.future);
    final job = await until(() async {
      final job = await server.jobs.get(added.id);
      return job.error == null ? null : job as Object;
    });
    stop.complete();
    await working;
    final now = job as JobDetails;
    expect([now.status, now.error, now.attempts], [JobStatus.queued, 'no film', 1]);
    await server.jobs.cancel(added.id);
  });

  alone('jobs that the server gets are checked', () async {
    final added = await server.jobs.add('push', input: {'order': 42});
    final job = await server.jobs.wait(added.id);
    expect([
      job.status,
      job.result
    ], [
      JobStatus.succeeded,
      {'got': 'push'},
    ]);
    expect(pushed, [
      'signature_invalid',
      {'order': 42},
    ]);
  });

  alone('live lists follow rows, files, runs and jobs with one connection', () async {
    var connections = 0;
    final app = await person(
      'kim',
      through: Through((request, inner) {
        if (request.url.path.endsWith('/live')) connections++;
        return inner.send(request);
      }),
    );
    var (notes, some, files, run) = (<NotesRow>[], '', '', '');
    final shop = app.auth.user!.id;
    final started = await app.agents.start('helper', input: {'seconds': 1});
    final ofShop = app.from(pairs).where(shopOf.eq(shop)).select([shopOf, pairs.column('id')]);
    final all = <StreamSubscription<Object?>>[
      app.from(NotesTable.rows).order(NotesTable.stars, desc: true).live().listen((rows) => notes = rows),
      ofShop.live().listen((rows) => some = jsonEncode(rows)),
      app.files('photos').live(prefix: 'live/').listen((found) => files = found.map((file) => file.path).join(',')),
      app.agents.live(started.id).listen((now) => run = now.status),
    ];
    await until(() => run.isNotEmpty);
    final rows = app.from(NotesTable.rows);
    final [one, ...] = await rows.returning().insertAll([
      for (final stars in [1, 3, 2]) NotesTable.row(body: '$stars', stars: stars),
    ]);
    await until(() => notes.map((row) => row.body).join(',') == '3,2,1');
    final mine = rows.where(NotesTable.id.eq(one.id));
    await mine.update([NotesTable.stars.to(9)]);
    await until(() => notes.first.id == one.id);
    await mine.delete();
    await until(() => notes.length == 2);
    await app.from(pairs).insertAll([pair(shop, 2), pair(shop, 1)]);
    await until(
      () =>
          some ==
          jsonEncode([
            {'shop': shop, 'id': 1},
            {'shop': shop, 'id': 2},
          ]),
      'both pairs, not $some',
    );
    await app.files('photos').upload('live/b.txt', [1]);
    await app.files('photos').upload('live/a.txt', [1]);
    await until(() => files == 'live/a.txt,live/b.txt');
    await until(() => run == 'completed');
    expect(connections, 1);

    var status = '';
    final job = await server.jobs.add('push');
    all.add(server.jobs.live(job.id).listen((now) => status = now.status));
    await until(() => status == 'succeeded');
    await Future.wait([for (final one in all) one.cancel()]);
  });

  alone('no error says a token or a key', () async {
    expect(await wrong(client(key: '${public}x').from(NotesTable.rows).get()), 'key_invalid');
    expect(await wrong(ann.auth.signIn(email: 'nobody@example.test', password: password)), 'sign_in_failed');
    final secrets = [public, secret, env['jobSecret'], password, 'X-Amz-Signature', await ann.auth.token()];
    expect(errors.length, greaterThan(15));
    for (final error in errors) {
      for (final secret in [...secrets, 'stacship_refresh']) {
        expect('$error', isNot(contains(secret)));
      }
    }
  });

  test('nothing in cases.json is left out', () {
    final source = File('test/server_test.dart').readAsStringSync();
    for (final name in cases['server'] as List) {
      expect(source, anyOf(contains("withOthers('$name', "), contains("alone('$name', ")));
    }
  });
}

/// Send only a part of a file, and then lose the connection.
Future<Never> halfOf(http.BaseRequest request) async {
  final socket = await Socket.connect(request.url.host, request.url.port);
  socket.done.ignore();
  socket.listen(null, onError: (_) {});
  final headers = [for (final MapEntry(:key, :value) in request.headers.entries) '$key: $value\r\n'];
  final path = '${request.url.path}?${request.url.query}';
  socket.write(
    'PUT $path HTTP/1.1\r\nHost: ${request.url.authority}\r\n${headers.join()}'
    'Content-Length: ${request.contentLength}\r\n\r\nwh',
  );
  await socket.flush();
  await pause(100);
  socket.destroy();
  throw http.ClientException('lost');
}
