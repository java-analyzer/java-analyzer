class ReceiverDemo {
    void plain(ReceiverDemo this) {}

    String @A [] annotated(@A ReceiverDemo this, String param, String... vararg) {
        return null;
    }

    class Inner {
        Inner(@A ReceiverDemo ReceiverDemo.this, int x) {}
    }

    static class Box<T> {
        void generic(Box<T> this, T item) {}
    }
}
