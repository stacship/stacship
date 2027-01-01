import 'package:flutter/material.dart';

import 'backend.dart';
import 'lists_page.dart';

class PeoplePage extends StatefulWidget {
  const PeoplePage({super.key, required this.list, required this.user});

  final ListsRow list;
  final User user;

  @override
  State<PeoplePage> createState() => _PeoplePageState();
}

class _PeoplePageState extends State<PeoplePage> {
  late final _ofList = members.where(MembersTable.listId.eq(widget.list.id));
  late final _members = _ofList.order(MembersTable.email).live();

  bool get _isOwner => widget.list.owner == widget.user.id;

  Future<void> _share() async {
    final email = await askForText(
      context,
      title: 'Share ${widget.list.name}',
      hint: 'Email',
      button: 'Share',
      keyboard: TextInputType.emailAddress,
    );
    if (email == null) return;
    await attempt(() => members.insert(MembersTable.row(listId: widget.list.id, email: email.toLowerCase())));
  }

  Future<void> _remove(String email) => attempt(() => _ofList.where(MembersTable.email.eq(email)).delete());

  /// The owner deletes the list for everyone, and others only leave it.
  Future<void> _end() async {
    final name = widget.list.name;
    final isSure = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text(_isOwner ? 'Delete $name for everyone?' : 'Leave $name?'),
        actions: [
          TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
          TextButton(onPressed: () => Navigator.pop(context, true), child: Text(_isOwner ? 'Delete' : 'Leave')),
        ],
      ),
    );
    if (isSure != true) return;
    final ended = await attempt(
      () => _isOwner
          ? lists.where(ListsTable.id.eq(widget.list.id)).delete()
          : _ofList.where(MembersTable.email.eq(widget.user.email.toLowerCase())).delete(),
    );
    if (ended && mounted) Navigator.of(context).popUntil((page) => page.isFirst);
  }

  @override
  Widget build(BuildContext context) => Scaffold(
    appBar: AppBar(title: const Text('People')),
    body: StreamBuilder(
      stream: _members,
      builder: (_, now) => ListView(
        children: [
          Padding(
            padding: const EdgeInsets.all(16),
            child: Text(
              _isOwner
                  ? 'This is your list. Whoever you add sees it as soon as they sign in with that address.'
                  : 'Someone shared this list with you.',
            ),
          ),
          for (final member in now.data ?? <MembersRow>[])
            ListTile(
              title: Text(member.email),
              trailing: _isOwner
                  ? TextButton(onPressed: () => _remove(member.email), child: const Text('Remove'))
                  : null,
            ),
          Padding(
            padding: const EdgeInsets.all(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 8,
              children: [
                if (_isOwner) FilledButton(onPressed: _share, child: const Text('Share')),
                TextButton(
                  onPressed: _end,
                  style: TextButton.styleFrom(foregroundColor: Theme.of(context).colorScheme.error),
                  child: Text(_isOwner ? 'Delete list' : 'Leave list'),
                ),
              ],
            ),
          ),
        ],
      ),
    ),
  );
}
