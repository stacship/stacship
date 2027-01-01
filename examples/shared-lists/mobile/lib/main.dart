import 'package:flutter/material.dart';

import 'backend.dart';
import 'lists_page.dart';
import 'sign_in_page.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await app.ready;
  runApp(const SharedLists());
}

class SharedLists extends StatefulWidget {
  const SharedLists({super.key});

  @override
  State<SharedLists> createState() => _SharedListsState();
}

class _SharedListsState extends State<SharedLists> {
  final _people = app.auth.changes;

  @override
  Widget build(BuildContext context) => StreamBuilder(
    stream: _people,
    initialData: app.auth.user,
    builder: (_, now) => MaterialApp(
      // A new one for each person, so that no page of someone else stays open...
      key: ValueKey(now.data?.id),
      title: 'Shared lists',
      scaffoldMessengerKey: messenger,
      theme: _theme(Brightness.light),
      darkTheme: _theme(Brightness.dark),
      home: now.data == null ? const SignInPage() : ListsPage(user: now.data!),
    ),
  );
}

ThemeData _theme(Brightness brightness) {
  const accent = Color(0xffd4f51e);
  const onAccent = Color(0xff1c1c1c);
  final isLight = brightness == Brightness.light;
  final ink = isLight ? const Color(0xff1c1c1c) : const Color(0xffededed);
  final page = isLight ? const Color(0xfffdfdfd) : const Color(0xff121212);
  final colors = ColorScheme.fromSeed(seedColor: ink, brightness: brightness, dynamicSchemeVariant: .monochrome)
      .copyWith(
        primary: ink,
        onPrimary: page,
        surface: page,
        onSurface: ink,
        onSurfaceVariant: isLight ? const Color(0xff6b6b6b) : const Color(0xffa3a3a3),
        outlineVariant: isLight ? const Color(0xffe6e6e6) : const Color(0xff383838),
      );

  return ThemeData(
    colorScheme: colors,
    filledButtonTheme: FilledButtonThemeData(
      style: FilledButton.styleFrom(
        backgroundColor: accent,
        foregroundColor: onAccent,
        minimumSize: const Size(64, 48),
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
      ),
    ),
    inputDecorationTheme: InputDecorationTheme(border: OutlineInputBorder(borderRadius: BorderRadius.circular(10))),
  );
}
