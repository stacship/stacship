import 'package:flutter/material.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

import 'stacship/stacship.dart';
import 'stacship/tables.dart';

export 'stacship/stacship.dart';
export 'stacship/tables.dart';

/// Both come from the file that `stacship keys create` writes: `flutter run --dart-define-from-file=../.env`.
final app = StacShip(
  url: const String.fromEnvironment('STACSHIP_URL'),
  key: const String.fromEnvironment('STACSHIP_PUBLIC_KEY'),
  store: const SecureStore(),
);
final lists = app.from(ListsTable.rows);
final items = app.from(ItemsTable.rows);
final members = app.from(MembersTable.rows);
final photos = app.files('photos');

/// Keeps the session in the phone's secure storage.
final class SecureStore implements SessionStore {
  const SecureStore();

  static const _storage = FlutterSecureStorage();

  @override
  Future<String?> read(String name) => _storage.read(key: name);

  @override
  Future<void> write(String name, String? value) => _storage.write(key: name, value: value);
}

final messenger = GlobalKey<ScaffoldMessengerState>();

void say(String message) => messenger.currentState
  ?..hideCurrentSnackBar()
  ..showSnackBar(SnackBar(content: Text(message)));

/// Do something, and tell the person when it fails.
Future<bool> attempt(Future<void> Function() action) async {
  try {
    await action();
    return true;
  } on StacShipError catch (error) {
    say(error.message);
    return false;
  }
}
