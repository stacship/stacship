import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:shared_lists/backend.dart';
import 'package:shared_lists/list_page.dart';
import 'package:shared_lists/sign_in_page.dart';

ItemsRow item(int id, String text, {String? section, bool done = false}) => ItemsRow(
  id: id,
  listId: 'l',
  text: text,
  done: done,
  section: section,
  position: id,
  photo: null,
  createdAt: DateTime(2027),
);

void main() {
  testWidgets('items are shown by section, and what is done comes last', (tester) async {
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: ItemList(
            items: [
              item(1, 'Apples', section: 'Fruit'),
              item(2, 'Pears', section: 'Fruit', done: true),
              item(3, 'Soap', section: 'Household'),
              item(4, 'Stamps'),
            ],
          ),
        ),
      ),
    );

    final shown = tester.widgetList<Text>(find.byType(Text)).map((text) => text.data).toList();
    expect(shown, ['Fruit', 'Apples', 'Household', 'Soap', 'Not sorted yet', 'Stamps', 'Done', 'Pears']);
  });

  testWidgets('a new account asks for an address first', (tester) async {
    await tester.pumpWidget(const MaterialApp(home: SignInPage()));
    expect(find.text('Password'), findsOneWidget);
    await tester.tap(find.text('Create an account'));
    await tester.pump();
    expect(find.text('Send me a code'), findsOneWidget);
    expect(find.text('Password'), findsNothing);
  });
}
