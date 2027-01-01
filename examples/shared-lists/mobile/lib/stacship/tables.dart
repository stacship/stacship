// Written by `stacship sdk`. Don't edit this file, because the next `stacship sdk` replaces it. StacShip's SDK has the MIT license.
// dart format off
// ignore_for_file: type=lint

import 'table.dart';

/// The columns of `items`.
abstract final class ItemsTable {
  static const rows = DbTable<ItemsRow>('items', ItemsRow.fromJson, key: ['id']);

  static const id = DbColumn<ItemsRow, int>('id');
  static const listId = DbColumn<ItemsRow, String>('list_id');
  static const text = DbColumn<ItemsRow, String>('text');
  static const done = DbColumn<ItemsRow, bool>('done');
  static const section = DbColumn<ItemsRow, String?>('section');
  static const position = DbColumn<ItemsRow, int>('position');
  static const photo = DbColumn<ItemsRow, String?>('photo');
  static const createdAt = DbColumn<ItemsRow, DateTime>('created_at');

  /// A new row. What is left out gets its default, or stays empty.
  static NewRow<ItemsRow> row({
    required String listId,
    required String text,
    bool? done,
    String? section,
    int? position,
    String? photo,
    DateTime? createdAt,
  }) => NewRow({
    'list_id': listId,
    'text': text,
    if (done != null) 'done': done,
    if (section != null) 'section': section,
    if (position != null) 'position': position,
    if (photo != null) 'photo': photo,
    if (createdAt != null) 'created_at': createdAt.toUtc().toIso8601String(),
  });
}

/// A row of `items`.
final class ItemsRow {
  const ItemsRow({
    required this.id,
    required this.listId,
    required this.text,
    required this.done,
    required this.section,
    required this.position,
    required this.photo,
    required this.createdAt,
  });

  factory ItemsRow.fromJson(Map<String, dynamic> json) => ItemsRow(
    id: json['id'] as int,
    listId: json['list_id'] as String,
    text: json['text'] as String,
    done: json['done'] as bool,
    section: json['section'] as String?,
    position: json['position'] as int,
    photo: json['photo'] as String?,
    createdAt: DateTime.parse(json['created_at'] as String),
  );

  /// `bigint`
  final int id;

  /// `uuid`
  final String listId;
  final String text;
  final bool done;
  final String? section;
  final int position;
  final String? photo;

  /// `timestamp with time zone`
  final DateTime createdAt;
}

/// The columns of `lists`.
abstract final class ListsTable {
  static const rows = DbTable<ListsRow>('lists', ListsRow.fromJson, key: ['id']);

  static const id = DbColumn<ListsRow, String>('id');
  static const name = DbColumn<ListsRow, String>('name');
  static const owner = DbColumn<ListsRow, String>('owner');
  static const createdAt = DbColumn<ListsRow, DateTime>('created_at');
  static const updatedAt = DbColumn<ListsRow, DateTime>('updated_at');

  /// A new row. What is left out gets its default, or stays empty.
  static NewRow<ListsRow> row({
    String? id,
    required String name,
    String? owner,
    DateTime? createdAt,
    DateTime? updatedAt,
  }) => NewRow({
    if (id != null) 'id': id,
    'name': name,
    if (owner != null) 'owner': owner,
    if (createdAt != null) 'created_at': createdAt.toUtc().toIso8601String(),
    if (updatedAt != null) 'updated_at': updatedAt.toUtc().toIso8601String(),
  });
}

/// A row of `lists`.
final class ListsRow {
  const ListsRow({
    required this.id,
    required this.name,
    required this.owner,
    required this.createdAt,
    required this.updatedAt,
  });

  factory ListsRow.fromJson(Map<String, dynamic> json) => ListsRow(
    id: json['id'] as String,
    name: json['name'] as String,
    owner: json['owner'] as String,
    createdAt: DateTime.parse(json['created_at'] as String),
    updatedAt: DateTime.parse(json['updated_at'] as String),
  );

  /// `uuid`
  final String id;
  final String name;

  /// `uuid`
  final String owner;

  /// `timestamp with time zone`
  final DateTime createdAt;

  /// `timestamp with time zone`
  final DateTime updatedAt;
}

/// The columns of `members`.
abstract final class MembersTable {
  static const rows = DbTable<MembersRow>('members', MembersRow.fromJson, key: ['list_id', 'email']);

  static const listId = DbColumn<MembersRow, String>('list_id');
  static const email = DbColumn<MembersRow, String>('email');

  /// A new row. What is left out gets its default, or stays empty.
  static NewRow<MembersRow> row({
    required String listId,
    required String email,
  }) => NewRow({
    'list_id': listId,
    'email': email,
  });
}

/// A row of `members`.
final class MembersRow {
  const MembersRow({
    required this.listId,
    required this.email,
  });

  factory MembersRow.fromJson(Map<String, dynamic> json) => MembersRow(
    listId: json['list_id'] as String,
    email: json['email'] as String,
  );

  /// `uuid`
  final String listId;
  final String email;
}
