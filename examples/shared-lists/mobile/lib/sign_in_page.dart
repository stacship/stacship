import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'backend.dart';

/// Signing up and a new password both go by a code that comes by email.
enum _Step {
  signIn('Sign in', 'Sign in'),
  signUp('Create an account', 'Send me a code'),
  forgot('Forgot your password?', 'Send me a code'),
  signUpCode('Check your email', 'Create account'),
  forgotCode('Check your email', 'Save and sign in');

  const _Step(this.title, this.button);

  final String title, button;

  bool get hasCode => this == signUpCode || this == forgotCode;
}

class SignInPage extends StatefulWidget {
  const SignInPage({super.key});

  @override
  State<SignInPage> createState() => _SignInPageState();
}

class _SignInPageState extends State<SignInPage> {
  final _email = TextEditingController(), _password = TextEditingController(), _code = TextEditingController();
  var _step = _Step.signIn;
  var _isBusy = false;

  @override
  void dispose() {
    for (final field in [_email, _password, _code]) {
      field.dispose();
    }
    super.dispose();
  }

  Future<void> _submit() async {
    final (email, password, code) = (_email.text.trim(), _password.text, _code.text.trim());
    setState(() => _isBusy = true);
    await attempt(() async {
      switch (_step) {
        case _Step.signIn:
          await app.auth.signIn(email: email, password: password);
        case _Step.signUpCode:
          await app.auth.verify(email: email, code: code, password: password);
        case _Step.forgotCode:
          await app.auth.resetPassword(email: email, code: code, password: password);
        case _Step.signUp:
          await app.auth.signUp(email: email);
          _go(_Step.signUpCode);
        case _Step.forgot:
          await app.auth.forgotPassword(email: email);
          _go(_Step.forgotCode);
      }
    });
    if (mounted) setState(() => _isBusy = false);
  }

  void _go(_Step step) {
    if (!mounted) return;
    setState(() => _step = step);
    _password.clear();
    _code.clear();
  }

  @override
  Widget build(BuildContext context) {
    final texts = Theme.of(context).textTheme;

    return Scaffold(
      body: SafeArea(
        child: AutofillGroup(
          child: ListView(
            padding: const EdgeInsets.fromLTRB(24, 72, 24, 24),
            children: [
              Text(_step.title, style: texts.headlineMedium),
              const SizedBox(height: 24),
              if (_step.hasCode) ...[
                Text('If ${_email.text.trim()} is right, a code with 6 digits is there now.'),
                const SizedBox(height: 16),
                TextField(
                  controller: _code,
                  decoration: const InputDecoration(labelText: 'Code'),
                  keyboardType: TextInputType.number,
                  inputFormatters: [FilteringTextInputFormatter.digitsOnly, LengthLimitingTextInputFormatter(6)],
                  autofillHints: const [AutofillHints.oneTimeCode],
                ),
              ] else
                TextField(
                  controller: _email,
                  decoration: const InputDecoration(labelText: 'Email'),
                  keyboardType: TextInputType.emailAddress,
                  autocorrect: false,
                  autofillHints: const [AutofillHints.email],
                ),
              if (_step.hasCode || _step == _Step.signIn) ...[
                const SizedBox(height: 16),
                TextField(
                  controller: _password,
                  decoration: InputDecoration(labelText: _step.hasCode ? 'New password' : 'Password'),
                  obscureText: true,
                  autofillHints: [_step.hasCode ? AutofillHints.newPassword : AutofillHints.password],
                  onSubmitted: (_) => _submit(),
                ),
              ],
              const SizedBox(height: 16),
              FilledButton(onPressed: _isBusy ? null : _submit, child: Text(_step.button)),
              const SizedBox(height: 8),
              if (_step == _Step.signIn) ...[
                TextButton(onPressed: () => _go(_Step.signUp), child: const Text('Create an account')),
                TextButton(onPressed: () => _go(_Step.forgot), child: const Text('Forgot your password?')),
              ] else
                TextButton(onPressed: () => _go(_Step.signIn), child: const Text('Sign in instead')),
            ],
          ),
        ),
      ),
    );
  }
}
